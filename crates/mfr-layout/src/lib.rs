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
    DateFormat, DecisionBlock, DocumentKind, IndorsementBlock, LetterheadMode, MfrDocument,
    Paragraph, SignatureBlock, compute_paragraph_labels, format_attention_line, format_date,
};
use serde::{Deserialize, Serialize};

pub use text::{
    FONT_ASCENT_FACTOR, LINE_HEIGHT_FACTOR, copperplate_width_estimate_pt, line_height_pt,
    text_width_pt, wrap_signature_text, wrap_text,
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
/// Optional unit seal at the upper right: mirror of [`SEAL_RECT`] (0.5" from the top and right
/// edges, 1.0" square).
pub const UNIT_SEAL_RECT: Rect = Rect {
    x_pt: LETTER_WIDTH_PT - 0.5 * INCH_PT - 1.0 * INCH_PT,
    y_pt: 0.5 * INCH_PT,
    width_pt: 1.0 * INCH_PT,
    height_pt: 1.0 * INCH_PT,
};
/// Horizontal corridor between the DAF seal and the unit seal (1.5" .. 7.0") that letterhead
/// lines are wrapped into whenever a seal is shown, so long organization names never overlap
/// either seal.
pub const LETTERHEAD_SEAL_CORRIDOR_PT: (f32, f32) = (
    SEAL_RECT.x_pt + SEAL_RECT.width_pt,
    UNIT_SEAL_RECT.x_pt,
);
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
pub const DUAL_SIGNATURE_GUTTER_PT: f32 = 0.25 * INCH_PT;
/// First text line of an Explanatory / Compact Note MFR: the standard 1" top margin.
pub const NOTE_TOP_PT: f32 = 1.0 * INCH_PT;
/// Space between columns when two or three office symbols share a `MEMORANDUM FOR` line.
const ADDRESS_COLUMN_GAP: &str = "   ";
/// At most three office symbols share one `MEMORANDUM FOR` line (AFH 33-337 p. 164).
const MAX_ADDRESS_COLUMNS: usize = 3;

/// `true` for the two record-copy MFR forms (Explanatory Note and Compact Note).
fn is_note(kind: DocumentKind) -> bool {
    matches!(
        kind,
        DocumentKind::MfrExplanatoryNote | DocumentKind::MfrCompactNote
    )
}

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
    /// Indorsement heading lines (`1st Ind, ORG/SYMBOL` + date, `MEMORANDUM FOR`, or the
    /// p. 183 separate-page heading).
    IndorsementHeading,
    /// Paragraph label inside an indorsement body.
    IndorsementParagraphLabel,
    /// Paragraph text inside an indorsement body.
    IndorsementParagraphText,
    /// Indorser signature block (and its `//SIGNED//` stamp).
    IndorsementSignature,
    /// Decision block heading and/or decision date.
    DecisionHeading,
    /// `APPROVE / DISAPPROVE` (or `CONCUR / NONCONCUR`) line and approver comments.
    DecisionChoice,
    /// Approver signature block (and its `//SIGNED//` stamp).
    DecisionSignature,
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
    /// Unit seal placement at the upper right (page 1, computer-generated letterhead when a
    /// unit seal is configured). Renderers skip it if the image file cannot be loaded.
    pub unit_seal: Option<Rect>,
    pub elements: Vec<RenderedElement>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignatureRole {
    /// Senior/primary signer at 4.5".
    Primary,
    /// Junior signer at the left margin (dual signatures).
    Junior,
    /// Signer of indorsement `n` (index into `doc.indorsements`).
    Indorser(usize),
    /// Approving official of decision block `n` (index into `doc.decision_blocks`).
    Approver(usize),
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
    /// `DISTRIBUTION:` did not fit and is listed on a separate page (AFH 33-337 p. 173).
    pub distribution_on_separate_page: bool,
    /// Indices (into `doc.indorsements`) of indorsements that start on a separate page and
    /// therefore carry the full AFH 33-337 p. 183 separate-page heading.
    pub separate_page_indorsements: Vec<usize>,
    /// The document element that starts page 2 (`None` for 1-page documents). Flow-based
    /// renderers (DOCX) use it to switch to the 1" continuation margins exactly where the
    /// layout engine breaks the page.
    pub page2_start: Option<FlowAnchor>,
}

/// Identifies the document element a laid-out block came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlowAnchor {
    Heading,
    /// Body paragraph `n` of the basic memorandum (`split` when it continues from page 1).
    BodyParagraph { index: usize, split: bool },
    Signature,
    Attachments,
    CourtesyCopies,
    Distribution,
    FileDesignator,
    /// Attachment or distribution list moved to its own page.
    OverflowList,
    Decision(usize),
    /// Indorsement `n` (heading, body, or signature).
    Indorsement(usize),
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
    // Explanatory / Compact Note MFRs are written on a record copy, not a fresh memo: they
    // keep the record copy's standard 1" margins (AFH 33-337 p. 188) whatever their length.
    let mut margins = if doc.auto_margins && !is_note(doc.kind) {
        PageMargins::for_line_count(estimated_body_lines)
    } else {
        PageMargins::standard()
    };
    if is_note(doc.kind) {
        // No letterhead and no 1.75" date position: they start at the 1" top margin.
        margins.top_to_date_pt = NOTE_TOP_PT;
    }
    let ctx = Ctx {
        size: font_size_pt,
        lh: line_height_pt(font_size_pt),
        left: margins.left_pt,
        right_edge: LETTER_WIDTH_PT - margins.right_pt,
    };
    // AFH 33-337 p. 179: widened (short-memo) margins apply to page 1 only; continuation
    // pages always use 1" margins (page number flush right at 7.5").
    let standard = PageMargins::standard();
    let cont_ctx = Ctx {
        left: standard.left_pt,
        right_edge: LETTER_WIDTH_PT - standard.right_pt,
        ..ctx
    };
    let shift_left = ctx.left - cont_ctx.left;
    let shift_right = cont_ctx.right_edge - ctx.right_edge;
    let widened = shift_left.abs() > 0.01 || shift_right.abs() > 0.01;

    let mut blocks = build_blocks(doc, &ctx);
    if widened {
        let cont_blocks = build_blocks(doc, &cont_ctx);
        debug_assert_eq!(blocks.len(), cont_blocks.len());
        for (b, c) in blocks.iter_mut().zip(cont_blocks) {
            b.page1_width = true;
            b.cont = Some(Box::new(c));
        }
    }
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
            unit_seal: None,
            elements: Vec::new(),
        })
        .collect();

    if !is_note(doc.kind) {
        add_letterhead(doc, &mut pages[0]);
    }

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
        // Lines wrapped for page 1's widened margins that still land on a continuation page
        // (split paragraphs, text pulled onto the signature page) move to the 1" margins.
        let reflow = pl.page > 0 && block.page1_width;
        let shift_x = |x: f32, align: TextAlign| {
            if !reflow || x >= SIGNATURE_X_PT - 0.5 {
                x
            } else if align == TextAlign::Right {
                x + shift_right
            } else {
                x - shift_left
            }
        };
        for piece in &block.lines[pl.line].pieces {
            let mut e = piece.render(y);
            e.x_pt = shift_x(e.x_pt, e.align);
            pages[pl.page].elements.push(e);
        }
        if block.name_line == Some(pl.line) {
            // Notes sign on the name line itself (no blank signing space, p. 188).
            let space = block.signing_space_lines as f32 * ctx.lh;
            let (top, height) = if space > 0.0 { (y - space, space) } else { (y, ctx.lh) };
            signatures.extend(block.sig_columns.iter().map(|&(role, x, w)| SignatureRect {
                role,
                page_index: pl.page,
                x_pt: shift_x(x, TextAlign::Left),
                y_pt: top,
                width_pt: w,
                height_pt: height,
            }));
        }
    }

    let page2_start = pag.placements.iter().find(|p| p.page == 1).map(|p| {
        let anchor = blocks[p.block].anchor;
        match anchor {
            FlowAnchor::BodyParagraph { index, .. } => FlowAnchor::BodyParagraph {
                index,
                split: p.line > 0,
            },
            other => other,
        }
    });
    // AFH 33-337 p. 171: a long single signer's block moves left; report the real position.
    let signature_x_pt = signatures
        .iter()
        .find(|s| s.role == SignatureRole::Primary)
        .map_or(SIGNATURE_X_PT, |s| s.x_pt);

    let page_count = pages.len();
    let numbered = page_count >= 3 || (page_count == 2 && doc.show_page_numbers_on_two_page);
    if numbered {
        for page in pages.iter_mut().skip(1) {
            let label = (page.index + 1).to_string();
            let mut piece = cont_ctx.piece(ElementKind::PageNumber, label, 0.0);
            piece.x = cont_ctx.right_edge - piece.width;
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
            signature_x_pt,
        },
        line_height_pt: ctx.lh,
        signatures,
        attachments_on_separate_page: pag.attachments_overflow,
        lines_pulled_for_signature: pag.pulled,
        distribution_on_separate_page: pag.distribution_overflow,
        separate_page_indorsements: pag.separate_indorsements,
        page2_start,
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
    paragraph_blocks(&doc.paragraphs, &ctx)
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
    // With a seal shown, every letterhead line stays inside the corridor between the seals.
    let seals = doc.letterhead.show_seal || doc.letterhead.unit_seal_path.is_some();
    let (corridor_l, corridor_r) = LETTERHEAD_SEAL_CORRIDOR_PT;
    let max_width = if seals { corridor_r - corridor_l } else { LETTER_WIDTH_PT - 2.0 * INCH_PT };
    for (kind, text, size) in lines {
        for text in wrap_letterhead(&text.to_uppercase(), max_width, size) {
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
    }
    if doc.letterhead.show_seal {
        page.seal = Some(SEAL_RECT);
    }
    if doc.letterhead.unit_seal_path.is_some() {
        page.unit_seal = Some(UNIT_SEAL_RECT);
    }
}

/// Greedy word wrap of a letterhead line (Copperplate Gothic metrics) to `max_width`.
/// A single word wider than the corridor stays on its own line.
pub fn wrap_letterhead(text: &str, max_width: f32, size: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let candidate = if cur.is_empty() {
            word.to_string()
        } else {
            format!("{cur} {word}")
        };
        if cur.is_empty() || copperplate_width_estimate_pt(&candidate, size) <= max_width {
            cur = candidate;
        } else {
            lines.push(std::mem::replace(&mut cur, word.to_string()));
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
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
    /// An approver decision block (kept whole, never split across pages).
    Decision,
    Attachments,
    Distribution,
    /// An attachment or distribution list moved to its own page.
    OverflowList,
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
    /// Blank lines above the name line reserved for the handwritten/CAC signature.
    signing_space_lines: usize,
    /// Attachments / distribution: replacement lines used when the list overflows to its
    /// own page.
    overflow_alt: Option<Vec<FlowLine>>,
    /// Indorsement heading: AFH 33-337 p. 183 separate-page heading, used when the
    /// indorsement starts on a new page.
    separate_alt: Option<Vec<FlowLine>>,
    /// Index into `doc.indorsements` for an indorsement heading block.
    indorsement: Option<usize>,
    /// Always start on a fresh page.
    new_page: bool,
    /// Lines wrapped for page 1's widened margins (shifted to 1" on continuation pages).
    page1_width: bool,
    /// The same block wrapped for the 1" continuation-page margins.
    cont: Option<Box<Block>>,
    /// Document element this block renders.
    anchor: FlowAnchor,
    /// Indorsement heading: lines of its first body block that must share its page.
    keep_with_next_lines: usize,
}

impl Block {
    fn new(kind: BlockKind, gap_before: usize, lines: Vec<FlowLine>) -> Self {
        Self {
            kind,
            gap_before,
            lines,
            name_line: None,
            sig_columns: Vec::new(),
            signing_space_lines: 3,
            overflow_alt: None,
            separate_alt: None,
            indorsement: None,
            new_page: false,
            page1_width: false,
            cont: None,
            anchor: FlowAnchor::Heading,
            keep_with_next_lines: 0,
        }
    }

    fn anchored(mut self, anchor: FlowAnchor) -> Self {
        self.anchor = anchor;
        self
    }
}

#[derive(Clone, Copy)]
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
    match doc.kind {
        DocumentKind::MfrCompactNote => return compact_note_blocks(doc, ctx),
        DocumentKind::MfrExplanatoryNote => {
            let mut blocks = vec![explanatory_heading_block(doc, ctx)];
            blocks.extend(main_body_blocks(&doc.paragraphs, ctx));
            let sig = note_signoff_block(doc, ctx, false);
            let has_sig = sig.is_some();
            blocks.extend(sig.map(|b| b.anchored(FlowAnchor::Signature)));
            closing_blocks(doc, ctx, has_sig, &mut blocks);
            return blocks;
        }
        _ => {}
    }

    let mut blocks = vec![heading_block(doc, ctx)];
    blocks.extend(main_body_blocks(&doc.paragraphs, ctx));

    let sig = signature_block(
        doc.authority_line.as_deref(),
        doc.signature.as_ref(),
        doc.dual_signature_left.as_ref(),
        ctx,
        SigSpec::MAIN,
    );
    let has_sig = sig.is_some();
    blocks.extend(sig.map(|b| b.anchored(FlowAnchor::Signature)));
    let before_closing = blocks.len();
    closing_blocks(doc, ctx, has_sig, &mut blocks);
    let has_closing = blocks.len() > before_closing;

    // Approver decision blocks: the first on the 3rd line below the closing elements (2nd
    // line below the signature block when there are none), each later one on the 3rd line
    // below the previous decision.
    for (k, decision) in doc.decision_blocks.iter().enumerate() {
        let gap = if k > 0 || has_closing { 2 } else { 1 };
        blocks.push(decision_block(doc, k, decision, ctx, gap));
    }

    // Indorsements: each begins on the 2nd line below the last element of the original
    // memorandum (or the previous indorsement), AFH 33-337 p. 182.
    for (k, ind) in doc.indorsements.iter().enumerate() {
        blocks.extend(indorsement_blocks(doc, k, ind, ctx));
    }
    blocks
}

/// Element kinds of one body (basic memorandum or indorsement).
#[derive(Clone, Copy)]
struct TextKinds {
    label: ElementKind,
    text: ElementKind,
}

impl TextKinds {
    const BODY: Self = Self {
        label: ElementKind::ParagraphLabel,
        text: ElementKind::ParagraphText,
    };
    const INDORSEMENT: Self = Self {
        label: ElementKind::IndorsementParagraphLabel,
        text: ElementKind::IndorsementParagraphText,
    };
}

/// Body paragraphs, the first one on the 2nd line below the preceding element.
fn body_blocks(paragraphs: &[Paragraph], ctx: &Ctx, kinds: TextKinds) -> Vec<Block> {
    let mut body = paragraph_blocks_as(paragraphs, ctx, kinds);
    if let Some(first) = body.first_mut() {
        first.gap_before = 1;
    }
    body
}

/// The basic memorandum's body paragraphs, anchored to their paragraph index.
fn main_body_blocks(paragraphs: &[Paragraph], ctx: &Ctx) -> Vec<Block> {
    body_blocks(paragraphs, ctx, TextKinds::BODY)
        .into_iter()
        .enumerate()
        .map(|(index, b)| b.anchored(FlowAnchor::BodyParagraph { index, split: false }))
        .collect()
}

/// One approver decision block (request / proposal / decision memorandum): optional heading
/// and date, the `APPROVE / DISAPPROVE` line (a recorded decision is underlined), optional
/// comments, 4 blank signing lines, and the approver signature block at 4.5". The block is
/// indivisible, so the approver signature never stands apart from its decision line.
fn decision_block(
    doc: &MfrDocument,
    index: usize,
    decision: &DecisionBlock,
    ctx: &Ctx,
    gap_before: usize,
) -> Block {
    let mut lines = Vec::new();
    let heading = decision
        .heading
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty());
    let date = decision.date.map(|d| format_date(d, doc.date_format));
    match (heading, date) {
        (Some(h), Some(d)) => {
            lines.extend(heading_with_date(ctx, ElementKind::DecisionHeading, h, d));
        }
        (Some(h), None) => lines.extend(ctx.flush(ElementKind::DecisionHeading, h)),
        (None, Some(d)) => lines.extend(heading_with_date(ctx, ElementKind::DecisionHeading, "", d)),
        (None, None) => {}
    }
    if !lines.is_empty() {
        lines.push(blank());
    }

    let selected = decision.selected_choice();
    let mut choice = FlowLine::default();
    let mut x = ctx.left;
    let choices = decision.style.choices();
    for (i, label) in choices.iter().enumerate() {
        let mut piece = ctx.piece(ElementKind::DecisionChoice, *label, x);
        piece.underline = selected == Some(i);
        x += piece.width;
        choice.pieces.push(piece);
        if i + 1 < choices.len() {
            let sep = ctx.piece(ElementKind::DecisionChoice, " / ", x);
            x += sep.width;
            choice.pieces.push(sep);
        }
    }
    lines.push(choice);

    if let Some(comments) = decision.comments_text() {
        lines.push(blank());
        lines.extend(ctx.hanging(ElementKind::DecisionChoice, "Comments:  ", comments));
    }

    let mut block = Block::new(BlockKind::Decision, gap_before, Vec::new());
    if let Some(sig) = &decision.signature {
        let sig_x = shifted_signature_x(ctx, sig);
        // 4 blank signing lines (the last one carries an optional //SIGNED// stamp).
        lines.extend([blank(), blank(), blank()]);
        let mut stamp = blank();
        if sig.electronic_signed_stamp {
            stamp
                .pieces
                .push(ctx.piece(ElementKind::DecisionSignature, "//SIGNED//", sig_x));
        }
        lines.push(stamp);
        block.name_line = Some(lines.len());
        lines.extend(
            signature_rows(ctx, ElementKind::DecisionSignature, sig, sig_x, ctx.right_edge)
                .into_iter()
                .map(|p| FlowLine { pieces: vec![p] }),
        );
        block.sig_columns = vec![(SignatureRole::Approver(index), sig_x, ctx.right_edge - sig_x)];
        block.signing_space_lines = 4;
    }
    block.lines = lines;
    block.anchored(FlowAnchor::Decision(index))
}

/// Attachments, `cc:`, `DISTRIBUTION:` and the AFD, spaced per AFH 33-337 pp. 171-173:
/// the first one on the 3rd line below the signature block (2nd line below the text when
/// there is no signer), each later one on the 2nd line below the previous element.
fn closing_blocks(doc: &MfrDocument, ctx: &Ctx, has_sig: bool, blocks: &mut Vec<Block>) {
    let mut attachments = attachments_block(doc, ctx);
    if let Some(a) = attachments.as_mut().filter(|_| !has_sig) {
        a.gap_before = 1;
    }
    let has_atch = attachments.is_some();
    blocks.extend(attachments.map(|b| b.anchored(FlowAnchor::Attachments)));

    let after_closing_gap = |prior: bool| if prior || !has_sig { 1 } else { 2 };
    if !doc.courtesy_copies.is_empty() {
        let mut lines = ctx.flush(ElementKind::CourtesyCopies, "cc:");
        for cc in &doc.courtesy_copies {
            let text = match &cc.note {
                Some(note) if !note.is_empty() => format!("{} {}", cc.recipient, note),
                _ => cc.recipient.clone(),
            };
            lines.extend(ctx.flush(ElementKind::CourtesyCopies, &text));
        }
        blocks.push(
            Block::new(BlockKind::Closing, after_closing_gap(has_atch), lines)
                .anchored(FlowAnchor::CourtesyCopies),
        );
    }
    if !doc.distribution.is_empty() {
        let mut lines = ctx.flush(ElementKind::Distribution, "DISTRIBUTION:");
        for d in &doc.distribution {
            lines.extend(ctx.flush(ElementKind::Distribution, d));
        }
        let prior = has_atch || !doc.courtesy_copies.is_empty();
        // AFH 33-337 p. 173: never split; `DISTRIBUTION (listed on next page)` on overflow.
        let mut block = Block::new(BlockKind::Distribution, after_closing_gap(prior), lines);
        block.overflow_alt = Some(ctx.flush(
            ElementKind::Distribution,
            "DISTRIBUTION (listed on next page)",
        ));
        blocks.push(block.anchored(FlowAnchor::Distribution));
    }
    if let Some(afd) = doc
        .automated_file_designator
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        let prior = has_atch || !doc.courtesy_copies.is_empty() || !doc.distribution.is_empty();
        let gap = if prior || !has_sig { 1 } else { 2 };
        blocks.push(
            Block::new(BlockKind::Closing, gap, ctx.flush(ElementKind::FileDesignator, afd))
                .anchored(FlowAnchor::FileDesignator),
        );
    }
}

/// Explanatory Note MFR header (AFH 33-337 p. 188): `MEMO FOR RECORD` flush left and the
/// short date (`18 Feb 14`) flush right on the same line. `MR ATTACHED` / `MR ON REVERSE`
/// (given as the `MEMORANDUM FOR` entry) replace the header text. No `SUBJECT:`.
fn explanatory_heading_block(doc: &MfrDocument, ctx: &Ctx) -> Block {
    let header = doc
        .memorandum_for
        .first()
        .map(|s| s.trim())
        .filter(|s| {
            let u = s.to_ascii_uppercase();
            u == "MR ATTACHED" || u == "MR ON REVERSE"
        })
        .unwrap_or("MEMO FOR RECORD");
    let mut pieces = vec![ctx.piece(ElementKind::MemorandumFor, header, ctx.left)];
    // The record-copy markers `MR ATTACHED` / `MR ON REVERSE` carry no date (p. 188).
    if header == "MEMO FOR RECORD" {
        let mut date = ctx.piece(
            ElementKind::Date,
            format_date(doc.date, DateFormat::MilitaryShort),
            0.0,
        );
        date.x = ctx.right_edge - date.width;
        date.align = TextAlign::Right;
        pieces.push(date);
    }
    let mut lines = vec![FlowLine { pieces }];
    lines.extend(reference_lines(doc, ctx));
    Block::new(BlockKind::Heading, 0, lines)
}

/// Compact Note MFR (AFH 33-337 p. 188): `MR:  <text>` wrapping flush left, followed by the
/// writer's last name and the day/month date (`19 Feb`) at 4.5".
fn compact_note_blocks(doc: &MfrDocument, ctx: &Ctx) -> Vec<Block> {
    let text = doc
        .paragraphs
        .iter()
        .map(|p| p.text.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("  ");
    let label = "MR:  ";
    let full_width = ctx.right_edge - ctx.left;
    let text_x = ctx.left + ctx.width(label);
    let lines = wrap_text(&text, ctx.right_edge - text_x, full_width, ctx.size)
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            let mut line = line_of(
                ctx,
                ElementKind::ParagraphText,
                t,
                if i == 0 { text_x } else { ctx.left },
            );
            if i == 0 {
                line.pieces
                    .insert(0, ctx.piece(ElementKind::MemorandumFor, "MR:", ctx.left));
            }
            line
        })
        .collect();
    let mut blocks = vec![Block::new(BlockKind::Paragraph, 0, lines)];
    blocks.extend(note_signoff_block(doc, ctx, true));
    blocks
}

/// Last-name sign-off of the note MFRs (no signature block, AFH 33-337 p. 188): the last
/// name sits on the line immediately below the text at 4.5" (an optional `//SIGNED//` stamp
/// takes that line and pushes the name one line down). Compact notes add the `DD Mmm` date
/// below the name. A second (junior) signer signs at the left margin.
fn note_signoff_block(doc: &MfrDocument, ctx: &Ctx, with_date: bool) -> Option<Block> {
    if doc.signature.is_none() && doc.dual_signature_left.is_none() {
        return None;
    }
    let date = doc.date.format("%-d %b").to_string();
    let columns: Vec<(SignatureRole, ElementKind, f32, f32, &SignatureBlock)> = [
        doc.signature.as_ref().map(|s| {
            (
                SignatureRole::Primary,
                ElementKind::SignatureBlock,
                SIGNATURE_X_PT,
                ctx.right_edge,
                s,
            )
        }),
        doc.dual_signature_left.as_ref().map(|s| {
            (
                SignatureRole::Junior,
                ElementKind::JuniorSignatureBlock,
                ctx.left,
                SIGNATURE_X_PT - DUAL_SIGNATURE_GUTTER_PT,
                s,
            )
        }),
    ]
    .into_iter()
    .flatten()
    .collect();

    let stamped = columns.iter().any(|c| c.4.electronic_signed_stamp);
    let name_row = usize::from(stamped);
    let mut lines = vec![blank(); name_row + 1 + usize::from(with_date)];
    for &(_, kind, x, _, sig) in &columns {
        if sig.electronic_signed_stamp {
            lines[0]
                .pieces
                .push(ctx.piece(ElementKind::SignedStamp, "//SIGNED//", x));
        }
        lines[name_row].pieces.push(ctx.piece(kind, sig.last_name(), x));
        if with_date {
            lines[name_row + 1]
                .pieces
                .push(ctx.piece(ElementKind::Date, &date, x));
        }
    }
    let mut block = Block::new(BlockKind::Signature, 0, lines);
    block.name_line = Some(name_row);
    block.signing_space_lines = 0;
    block.sig_columns = columns
        .iter()
        .map(|&(role, _, x, right, _)| (role, x, right - x))
        .collect();
    Some(block)
}

/// Text before the date on an indorsement heading line, flush left with the date flush right
/// on the same line (or on its own line below when they do not fit together).
fn heading_with_date(ctx: &Ctx, kind: ElementKind, heading: &str, date_text: String) -> Vec<FlowLine> {
    let mut date = ctx.piece(kind, date_text, 0.0);
    date.x = ctx.right_edge - date.width;
    date.align = TextAlign::Right;
    let date_w = date.width;
    let mut lines = ctx.aligned(kind, ctx.left, heading);
    if heading.is_empty() {
        lines = vec![FlowLine { pieces: vec![date] }];
    } else if ctx.left + ctx.width(heading) + ctx.width("  ") + date_w <= ctx.right_edge {
        lines[0].pieces.push(date);
    } else {
        lines.insert(1, FlowLine { pieces: vec![date] });
    }
    lines
}

/// One indorsement (AFH 33-337 p. 182): `1st Ind, ORG/SYMBOL` flush left with the date flush
/// right, `MEMORANDUM FOR` on the 2nd line below, then text and signature block as in the
/// basic memorandum. When the indorsement starts on a separate page the p. 183 heading is
/// used instead (see [`separate_page_indorsement_heading`]).
fn indorsement_blocks(
    doc: &MfrDocument,
    index: usize,
    ind: &IndorsementBlock,
    ctx: &Ctx,
) -> Vec<Block> {
    // Office symbols are typed in uppercase (AFH 33-337 pp. 165-166, 182).
    let office = ind.office_symbol.trim().to_uppercase();
    let heading = if office.is_empty() {
        ind.ordinal_label()
    } else {
        format!("{}, {office}", ind.ordinal_label())
    };
    let kind = ElementKind::IndorsementHeading;
    let mut lines = heading_with_date(ctx, kind, &heading, format_date(ind.date, doc.date_format));
    let mut alt = separate_page_indorsement_heading(doc, ind, ctx);
    if !ind.memorandum_for.trim().is_empty() {
        let memo_for = ctx.hanging(kind, "MEMORANDUM FOR  ", ind.memorandum_for.trim());
        for l in [&mut lines, &mut alt] {
            l.push(blank());
            l.extend(memo_for.iter().cloned());
        }
    }
    let anchor = FlowAnchor::Indorsement(index);
    let mut head = Block::new(BlockKind::Heading, 1, lines).anchored(anchor);
    head.separate_alt = Some(alt);
    head.indorsement = Some(index);
    let body: Vec<Block> = body_blocks(&ind.paragraphs, ctx, TextKinds::INDORSEMENT)
        .into_iter()
        .map(|b| b.anchored(anchor))
        .collect();
    // Never strand the heading: keep at least 2 lines of the first paragraph (a paragraph
    // under 4 lines is never split, so all of it) on the heading's page.
    head.keep_with_next_lines = body.first().map_or(0, |b| {
        let n = b.lines.len();
        if n < 4 { n } else { 2 }
    });
    let spec = SigSpec {
        kind: ElementKind::IndorsementSignature,
        stamp_kind: ElementKind::IndorsementSignature,
        role: SignatureRole::Indorser(index),
    };
    let mut blocks = vec![head];
    blocks.extend(body);
    blocks.extend(
        signature_block(None, ind.signature.as_ref(), None, ctx, spec).map(|b| b.anchored(anchor)),
    );
    blocks
}

/// AFH 33-337 p. 183 separate-page indorsement heading (without `MEMORANDUM FOR`):
/// `1st Ind to ORIG/SYMBOL, <date>, <Subject>`, a blank line, then the indorsing office flush
/// left with the indorsement date flush right.
fn separate_page_indorsement_heading(
    doc: &MfrDocument,
    ind: &IndorsementBlock,
    ctx: &Ctx,
) -> Vec<FlowLine> {
    let mut parts = Vec::new();
    if let Some(from) = doc.from.as_ref().map(|f| f.org_symbol.trim()).filter(|s| !s.is_empty()) {
        parts.push(from.to_uppercase());
    }
    parts.push(doc.formatted_date());
    let subject = doc.subject.trim();
    if !subject.is_empty() {
        parts.push(subject.to_string());
    }
    let line1 = format!("{} to {}", ind.ordinal_label(), parts.join(", "));
    let kind = ElementKind::IndorsementHeading;
    let mut lines = ctx.flush(kind, &line1);
    lines.push(blank());
    lines.extend(heading_with_date(
        ctx,
        kind,
        &ind.office_symbol.trim().to_uppercase(),
        format_date(ind.date, doc.date_format),
    ));
    lines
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
    let mut addr_lines = recipient_lines(ctx, addr_x, &recipients);
    addr_lines[0]
        .pieces
        .insert(0, ctx.piece(ElementKind::MemorandumFor, label, ctx.left));
    lines.extend(addr_lines);
    // `IN TURN` goes one line below the last address, aligned with the addresses (p. 165);
    // never twice when the author already typed it as the last recipient.
    let typed_in_turn = recipients
        .last()
        .is_some_and(|r| r.trim().eq_ignore_ascii_case("IN TURN"));
    if doc.kind == DocumentKind::InTurnMemo && !typed_in_turn {
        lines.extend(ctx.aligned(ElementKind::MemorandumFor, addr_x, "IN TURN"));
    }

    // ATTENTION:/ATTN:/THROUGH: immediately below, aligned under the address.
    // Uppercase, exactly 2 spaces after the colon (pp. 166, 182).
    if let Some(att) = doc.attention.as_deref().filter(|s| !s.trim().is_empty()) {
        let text = format_attention_line(att);
        lines.extend(ctx.aligned(ElementKind::Attention, addr_x, &text));
    }

    // FROM: (omitted on MFRs), 2nd line below.
    if !doc.kind.omits_from_line()
        && let Some(from) = &doc.from
    {
        lines.push(blank());
        let label = "FROM:  ";
        let x = ctx.left + ctx.width(label);
        // The originator's ORG/SYMBOL is typed in uppercase (AFH 33-337 p. 166).
        lines.extend(ctx.hanging(ElementKind::From, label, &from.org_symbol.to_uppercase()));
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
    let upper = subject.to_uppercase();
    if let Some(d) = doc.suspense_date
        && !upper.contains("SUSPENSE")
        && !upper.contains("SUSP:")
    {
        // Same date style as the rest of the memorandum (p. 164 consistency rule).
        subject = format!("{subject} (SUSPENSE: {})", format_date(d, doc.date_format));
    }
    lines.extend(ctx.hanging(ElementKind::Subject, "SUBJECT:  ", &subject));
    lines.extend(reference_lines(doc, ctx));

    Block::new(BlockKind::Heading, 0, lines)
}

/// Splits one `MEMORANDUM FOR` entry into office-symbol columns (tab or 2+ spaces apart).
pub fn address_columns(entry: &str) -> Vec<&str> {
    entry
        .split('\t')
        .flat_map(|part| part.split("  "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// `MEMORANDUM FOR` address lines. Each entry is one line aligned under the first address;
/// an entry holding 2 or 3 short office symbols (separated by a tab or 2+ spaces) is laid out
/// in columns aligned under the symbols of the first line (AFH 33-337 p. 164-165). Falls back
/// to single-spaced text when the columns would not fit.
fn recipient_lines(ctx: &Ctx, addr_x: f32, recipients: &[&str]) -> Vec<FlowLine> {
    // At most 3 office symbols per line (p. 164); longer rows continue on the next line.
    let rows: Vec<Vec<&str>> = recipients
        .iter()
        .flat_map(|r| {
            let cols = address_columns(r);
            if cols.is_empty() {
                return vec![vec![r.trim()]];
            }
            cols.chunks(MAX_ADDRESS_COLUMNS)
                .map(<[&str]>::to_vec)
                .collect::<Vec<_>>()
        })
        .collect();
    let ncols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if ncols > 1 {
        let mut widths = vec![0.0_f32; ncols];
        for row in &rows {
            for (k, cell) in row.iter().enumerate() {
                widths[k] = widths[k].max(ctx.width(cell));
            }
        }
        let gap = ctx.width(ADDRESS_COLUMN_GAP);
        let mut xs = vec![addr_x; ncols];
        for k in 1..ncols {
            xs[k] = xs[k - 1] + widths[k - 1] + gap;
        }
        if xs[ncols - 1] + widths[ncols - 1] <= ctx.right_edge + 0.01 {
            return rows
                .iter()
                .map(|row| FlowLine {
                    pieces: row
                        .iter()
                        .zip(&xs)
                        .map(|(cell, &x)| ctx.piece(ElementKind::MemorandumFor, *cell, x))
                        .collect(),
                })
                .collect();
        }
    }
    let mut lines = Vec::new();
    for row in &rows {
        lines.extend(ctx.aligned(ElementKind::MemorandumFor, addr_x, &row.join(" ")));
    }
    lines
}

/// Lowercase letter label for reference `i` (`a`..`z`, then `aa`, `ab`, ...).
fn reference_letter(i: usize) -> String {
    let mut n = i + 1;
    let mut out = String::new();
    while n > 0 {
        out.insert(0, (b'a' + ((n - 1) % 26) as u8) as char);
        n = (n - 1) / 26;
    }
    out
}

/// `Reference:` / `References:` lines (with the leading blank line), 2nd line below SUBJECT:.
fn reference_lines(doc: &MfrDocument, ctx: &Ctx) -> Vec<FlowLine> {
    let mut lines = Vec::new();
    if !doc.references.is_empty() {
        lines.push(blank());
        let cite = |r: &mfr_core::ReferenceItem| {
            let citation = r.citation.trim();
            if r.notal && !citation.to_ascii_uppercase().ends_with("(NOTAL)") {
                format!("{citation} (NOTAL)")
            } else {
                citation.to_string()
            }
        };
        if let [single] = doc.references.as_slice() {
            lines.extend(ctx.hanging(ElementKind::References, "Reference:  ", &cite(single)));
        } else {
            let label = "References:  ";
            let item_x = ctx.left + ctx.width(label);
            for (i, r) in doc.references.iter().enumerate() {
                let letter = format!("({}) ", reference_letter(i));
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
    lines
}

/// Nominal labels used to estimate indents when a depth is skipped.
const NOMINAL_LABELS: [&str; 7] = ["1.", "a.", "(1)", "(a)", "1", "a", "[1]"];

/// One block per body paragraph. The label of depth `d` aligns under the first character of
/// the depth `d - 1` text; every line after the first wraps flush with the left margin.
fn paragraph_blocks(paragraphs: &[Paragraph], ctx: &Ctx) -> Vec<Block> {
    paragraph_blocks_as(paragraphs, ctx, TextKinds::BODY)
}

fn paragraph_blocks_as(paragraphs: &[Paragraph], ctx: &Ctx, kinds: TextKinds) -> Vec<Block> {
    let labels = compute_paragraph_labels(paragraphs);
    let mut text_starts = [0.0_f32; 7];
    let mut x = ctx.left;
    for (d, nominal) in NOMINAL_LABELS.iter().enumerate() {
        x += ctx.width(nominal) + ctx.width(LABEL_SEPARATOR);
        text_starts[d] = x;
    }

    let full_width = ctx.right_edge - ctx.left;
    paragraphs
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
                    let mut line = line_of(ctx, kinds.text, t, x);
                    if i == 0 && !label.text.is_empty() {
                        let mut lp = ctx.piece(kinds.label, &label.text, label_x);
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

/// Left edge of a lone signature block (and its authority line): 4.5", or further left when
/// `name_line` would not fit on one line between 4.5" and `right_edge` (AFH 33-337 p. 171).
/// Never left of `left`; a name wider than the printable width wraps there under a hanging
/// indent instead. Shared by the layout, the exporters and the inline editor.
pub fn single_signature_x_pt(name_line: &str, left: f32, right_edge: f32, font_size_pt: f32) -> f32 {
    let name_w = text_width_pt(name_line.trim(), font_size_pt);
    if SIGNATURE_X_PT + name_w > right_edge {
        (right_edge - name_w).max(left)
    } else {
        SIGNATURE_X_PT
    }
}

/// Column geometry `(junior_right, primary_x, primary_right)` for dual signatures.
///
/// Places the primary (senior) column at `4.5"` when its `name_line` fits between `4.5"` and
/// `right_edge`. When `primary`'s `name_line` would otherwise wrap (for example on short memos
/// with `1.5"` margins or with a long rank/name), shifts the split point left toward a balanced
/// 50/50 split — always preserving [`DUAL_SIGNATURE_GUTTER_PT`] between the columns and never
/// starving the junior column below its own `name_line` (capped at half the printable width).
/// Shared by the layout engine, DOCX exporter, and inline canvas editor.
pub fn dual_signature_columns_pt(
    junior: &SignatureBlock,
    primary: &SignatureBlock,
    left: f32,
    right_edge: f32,
    font_size_pt: f32,
) -> (f32, f32, f32) {
    let primary_name_w = text_width_pt(primary.name_line.trim(), font_size_pt);
    let default_primary_x = SIGNATURE_X_PT;
    if default_primary_x + primary_name_w <= right_edge + 0.01 {
        return (
            default_primary_x - DUAL_SIGNATURE_GUTTER_PT,
            default_primary_x,
            right_edge,
        );
    }
    let printable = (right_edge - left).max(DUAL_SIGNATURE_GUTTER_PT + 2.0 * font_size_pt);
    let balanced_left_w = (printable - DUAL_SIGNATURE_GUTTER_PT) / 2.0;
    let junior_name_w = text_width_pt(junior.name_line.trim(), font_size_pt);
    let min_left_w = junior_name_w.max(1.75 * INCH_PT).min(balanced_left_w);
    let min_primary_x = left + min_left_w + DUAL_SIGNATURE_GUTTER_PT;
    let primary_x = (right_edge - primary_name_w)
        .max(min_primary_x)
        .min(default_primary_x);
    let junior_right = primary_x - DUAL_SIGNATURE_GUTTER_PT;
    (junior_right, primary_x, right_edge)
}

/// Signature block rows at `x`, wrapping long lines under the 3rd character of the line above
/// while keeping indivisible military tokens (`Lt Col`, `2d Lt`, `, USAF`, etc.) together.
fn signature_rows(ctx: &Ctx, kind: ElementKind, sig: &SignatureBlock, x: f32, right: f32) -> Vec<Piece> {
    let mut rows = Vec::new();
    let texts = [
        Some(sig.name_line.as_str()),
        Some(sig.title_or_office_line.as_str()),
        sig.organization_line.as_deref(),
    ];
    for text in texts.into_iter().flatten().map(str::trim).filter(|t| !t.is_empty()) {
        let indent: String = text.chars().take(2).collect();
        let cont_x = x + ctx.width(&indent);
        for (i, t) in wrap_signature_text(text, right - x, right - cont_x, ctx.size)
            .into_iter()
            .enumerate()
        {
            rows.push(ctx.piece(kind, t, if i == 0 { x } else { cont_x }));
        }
    }
    rows
}

/// Element kinds and signing role of a (primary) signature block.
#[derive(Clone, Copy)]
struct SigSpec {
    kind: ElementKind,
    stamp_kind: ElementKind,
    role: SignatureRole,
}

impl SigSpec {
    const MAIN: Self = Self {
        kind: ElementKind::SignatureBlock,
        stamp_kind: ElementKind::SignedStamp,
        role: SignatureRole::Primary,
    };
}

/// AFH 33-337 p. 171: a name line too long to fit between 4.5" and the right margin moves
/// the whole (single) signature block left rather than wrapping the name.
fn shifted_signature_x(ctx: &Ctx, sig: &SignatureBlock) -> f32 {
    single_signature_x_pt(&sig.name_line, ctx.left, ctx.right_edge, ctx.size)
}

fn signature_block(
    authority: Option<&str>,
    signature: Option<&SignatureBlock>,
    dual_signature_left: Option<&SignatureBlock>,
    ctx: &Ctx,
    spec: SigSpec,
) -> Option<Block> {
    // The authority line is always uppercase (`FOR THE COMMANDER`, AFH 33-337 p. 170).
    let authority = authority
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_uppercase);
    if signature.is_none() && dual_signature_left.is_none() {
        // No signer: an authority line alone sits 2nd line below the text.
        return authority.map(|a| {
            let lines = ctx.aligned(ElementKind::AuthorityLine, SIGNATURE_X_PT, &a);
            Block::new(BlockKind::Signature, 1, lines)
        });
    }

    // AFH 33-337 p. 171: a single signer whose name line does not fit between 4.5" and the right
    // margin shifts left; dual signatures keep balanced columns when the right name is long.
    let (junior_right, sig_x, primary_right) = match (signature, dual_signature_left) {
        (Some(sig), None) => (
            SIGNATURE_X_PT - DUAL_SIGNATURE_GUTTER_PT,
            shifted_signature_x(ctx, sig),
            ctx.right_edge,
        ),
        (Some(primary), Some(junior)) => {
            dual_signature_columns_pt(junior, primary, ctx.left, ctx.right_edge, ctx.size)
        }
        _ => (
            SIGNATURE_X_PT - DUAL_SIGNATURE_GUTTER_PT,
            SIGNATURE_X_PT,
            ctx.right_edge,
        ),
    };

    let mut lines = Vec::new();
    let gap_before = if let Some(a) = &authority {
        lines.extend(ctx.aligned(ElementKind::AuthorityLine, sig_x, a));
        lines.extend([blank(), blank(), blank()]);
        1
    } else {
        3
    };

    // Line directly above the name line: optional //SIGNED// stamp.
    let junior_x = ctx.left;
    let mut stamp = blank();
    let mut columns = Vec::new();
    let mut primary_rows = Vec::new();
    let mut junior_rows = Vec::new();
    if let Some(sig) = dual_signature_left {
        if sig.electronic_signed_stamp {
            stamp.pieces.push(ctx.piece(ElementKind::SignedStamp, "//SIGNED//", junior_x));
        }
        junior_rows = signature_rows(ctx, ElementKind::JuniorSignatureBlock, sig, junior_x, junior_right);
        columns.push((SignatureRole::Junior, junior_x, junior_right - junior_x));
    }
    if let Some(sig) = signature {
        if sig.electronic_signed_stamp {
            stamp
                .pieces
                .push(ctx.piece(spec.stamp_kind, "//SIGNED//", sig_x));
        }
        primary_rows = signature_rows(ctx, spec.kind, sig, sig_x, primary_right);
        columns.insert(0, (spec.role, sig_x, primary_right - sig_x));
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
    let describe = |a: &mfr_core::AttachmentItem| a.formatted_description();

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
    distribution_overflow: bool,
    separate_indorsements: Vec<usize>,
}

/// Places blocks line by line, enforcing:
/// - paragraphs under 4 lines are never split; longer ones keep >= 2 lines on each page;
/// - every continuation page carrying the end of the text keeps >= 2 lines of text: the
///   signature group (or, with no signer, the first closing element) never starts a
///   continuation page alone, and a 1-line final paragraph never stands alone (text lines
///   are pulled onto its page instead);
/// - attachments and `DISTRIBUTION:` are never split; on overflow a "listed on next page"
///   line replaces them and the list moves to its own page right after the basic
///   memorandum (before any indorsement);
/// - a block that starts on a continuation page switches to its 1" margin version, and an
///   indorsement that starts on a new page uses the p. 183 separate-page heading.
fn paginate(blocks: &mut Vec<Block>, cap_first: usize, cap_cont: usize) -> Pagination {
    let cap = |page: usize| if page == 0 { cap_first } else { cap_cont };
    let mut placements: Vec<Placement> = Vec::new();
    let (mut page, mut used) = (0usize, 0usize);
    let mut orphan_detected = false;
    let mut pulled = 0;
    let mut attachments_overflow = false;
    let mut distribution_overflow = false;
    let mut separate_indorsements = Vec::new();
    let mut guard_attempted: Vec<usize> = Vec::new();
    // Overflow lists go right after the basic memorandum, ahead of the indorsements.
    let mut list_insert_at = blocks
        .iter()
        .position(|b| b.indorsement.is_some())
        .unwrap_or(blocks.len());
    let (mut i, mut start) = (0usize, 0usize);

    while i < blocks.len() {
        if start == 0 {
            if blocks[i].new_page && used > 0 {
                page += 1;
                used = 0;
            }
            if page > 0 {
                if let Some(cont) = blocks[i].cont.take() {
                    blocks[i] = *cont;
                }
                if used == 0
                    && let Some(alt) = blocks[i].separate_alt.take()
                {
                    blocks[i].lines = alt;
                    separate_indorsements.extend(blocks[i].indorsement);
                }
            }
        }
        let len = blocks[i].lines.len();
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
        // An indorsement heading never ends a page without (the start of) its text: move
        // the whole indorsement to a new page, where it takes the p. 183 heading.
        if start == 0 && used > 0 && blocks[i].keep_with_next_lines > 0 {
            let next_gap = blocks.get(i + 1).map_or(0, |b| b.gap_before);
            if remaining + next_gap + blocks[i].keep_with_next_lines > avail {
                page += 1;
                used = 0;
                continue;
            }
        }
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

        // Hard rule (p. 169): at least 2 lines of text on a continuation page. The signature
        // block (or, without one, the first closing element / a 1-line final paragraph)
        // never starts a continuation page without them. Detect it up front (doesn't fit
        // here, or would land on a continuation page with < 2 text lines) and pull text
        // lines along.
        let kind = blocks[i].kind;
        let prev_kind = i.checked_sub(1).map(|p| blocks[p].kind);
        let is_sig = kind == BlockKind::Signature;
        let guarded = is_sig
            || (prev_kind == Some(BlockKind::Paragraph)
                && matches!(
                    kind,
                    BlockKind::Attachments | BlockKind::Distribution | BlockKind::Closing
                ))
            || (kind == BlockKind::Paragraph && i + 1 == blocks.len() && len == 1);
        if guarded && start == 0 && !guard_attempted.contains(&i) {
            guard_attempted.push(i);
            let fits = remaining <= avail;
            let own_text = if kind == BlockKind::Paragraph { remaining } else { 0 };
            let text_here = placements
                .iter()
                .rev()
                .take_while(|p| p.page == page)
                .filter(|p| blocks[p.block].kind == BlockKind::Paragraph)
                .count();
            if !fits || (page > 0 && text_here + own_text < 2) {
                if is_sig {
                    orphan_detected = true;
                }
                let m = pull_count(&placements, blocks, i, page);
                // Pulling the start of an indorsement's text would strand its heading: move
                // the whole indorsement to a new page instead (p. 183 heading).
                let first_moved = (m > 0)
                    .then(|| placements.len().checked_sub(m).map(|k| placements[k]))
                    .flatten();
                if let Some(fm) = first_moved
                    && fm.line == 0
                    && fm.block > 0
                    && blocks[fm.block - 1].keep_with_next_lines > 0
                    && let Some(head_pl) = placements.iter().find(|p| p.block == fm.block - 1)
                {
                    let head = fm.block - 1;
                    page = head_pl.page + 1;
                    placements.retain(|p| p.block < head);
                    used = 0;
                    i = head;
                    start = 0;
                    continue;
                }
                if m > 0 {
                    let moved = placements.split_off(placements.len() - m);
                    page = moved[0].page + 1;
                    if is_sig {
                        pulled = m;
                    }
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

        let overflowed = match kind {
            BlockKind::Attachments => attachments_overflow,
            BlockKind::Distribution => distribution_overflow,
            _ => true,
        };
        match kind {
            BlockKind::Attachments | BlockKind::Distribution if !overflowed => {
                // Use the "(listed on next page)" line only if it and the rest of the basic
                // memorandum's closing (`cc:`, AFD, ...) fit here; otherwise the whole
                // (unsplit) list simply moves to the next page.
                let tail: usize = blocks[i + 1..list_insert_at]
                    .iter()
                    .map(|b| b.gap_before + b.lines.len())
                    .sum();
                let alt_fits = blocks[i]
                    .overflow_alt
                    .as_ref()
                    .is_some_and(|alt| used + gap + alt.len() + tail <= cap(page));
                if alt_fits && let Some(alt) = blocks[i].overflow_alt.take() {
                    if kind == BlockKind::Attachments {
                        attachments_overflow = true;
                    } else {
                        distribution_overflow = true;
                    }
                    // The list goes on a continuation page: prefer its 1" margin version.
                    let list = match blocks[i].cont.take() {
                        Some(cont) => {
                            blocks[i].lines = alt;
                            cont.lines
                        }
                        None => std::mem::replace(&mut blocks[i].lines, alt),
                    };
                    let mut list_block =
                        Block::new(BlockKind::OverflowList, 0, list).anchored(FlowAnchor::OverflowList);
                    list_block.new_page = true;
                    blocks.insert(list_insert_at, list_block);
                    list_insert_at += 1;
                    // Whatever follows the list (an indorsement) starts on a fresh page.
                    if let Some(next) = blocks.get_mut(list_insert_at) {
                        next.new_page = true;
                    }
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
        distribution_overflow,
        separate_indorsements,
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
