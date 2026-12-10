//! Minimal line-flow layout used by the PDF exporter for the AFH 33-337 elements that
//! `mfr-layout` does not model: **explanatory-note / compact-note MFRs** (AFH 33-337 p. 188)
//! and **indorsements** (`1st Ind`, `2nd Ind`, ... p. 182).
//!
//! The flow reuses the exact geometry of the main layout (margins, font size, line height,
//! 4.5" signature axis, continuation-page rules) so these elements line up with the rest of
//! the PDF point-for-point.

use mfr_core::{
    DateFormat, IndorsementBlock, MfrDocument, SignatureBlock, compute_paragraph_labels,
    format_date,
};
use mfr_layout::{
    ElementKind, FONT_ASCENT_FACTOR, FontFace, LETTER_HEIGHT_PT, LETTER_WIDTH_PT, LayoutMetrics,
    PAGE_NUMBER_TOP_PT, RenderedDocument, RenderedElement, RenderedPage, SIGNATURE_X_PT,
    SignatureRect, SignatureRole, TextAlign, continuation_text_top, line_height_pt,
    text_width_pt, wrap_text,
};

use crate::{
    explanatory_header, extract_last_name, format_attachment_description, format_ordinal,
    format_reference_citation, index_to_alpha,
};

/// Spacing between a paragraph label and its text (two spaces).
const LABEL_SEPARATOR: &str = "  ";
/// Nominal paragraph labels used to estimate indents when a depth level is skipped.
const NOMINAL_LABELS: [&str; 7] = ["1.", "a.", "(1)", "(a)", "1", "a", "[1]"];
/// Top of the first line on an explanatory / compact note page (no letterhead): 1.0".
const NOTE_TOP_PT: f32 = 72.0;
const EPS: f32 = 1e-3;

#[derive(Debug, Clone, Copy)]
struct Geometry {
    size: f32,
    lh: f32,
    left: f32,
    right_edge: f32,
    bottom: f32,
    first_top: f32,
    cont_top: f32,
}

#[derive(Debug, Clone)]
struct Piece {
    kind: ElementKind,
    text: String,
    x: f32,
    align: TextAlign,
    underline: bool,
}

type Row = Vec<Piece>;

/// A run of rows placed together. `gap_before` blank rows precede it (dropped at the top of a
/// page); `min_head` / `min_tail` bound how a block may be split across pages (a block that
/// cannot be split within those bounds moves to the next page whole).
#[derive(Debug, Clone)]
struct Block {
    gap_before: usize,
    rows: Vec<Row>,
    min_head: usize,
    min_tail: usize,
    /// Row index of a signature name line (used to record a signing rectangle).
    sig_name_row: Option<usize>,
}

impl Block {
    fn new(gap_before: usize, rows: Vec<Row>) -> Self {
        Self {
            gap_before,
            rows,
            min_head: 2,
            min_tail: 2,
            sig_name_row: None,
        }
    }

    /// Never split across pages (AFH 33-337: attachment / address lists stay together).
    fn unsplittable(mut self) -> Self {
        self.min_head = self.rows.len();
        self
    }
}

impl Geometry {
    fn new(metrics: &LayoutMetrics, first_top: f32) -> Self {
        let size = metrics.font_size_pt;
        let lh = line_height_pt(size);
        Self {
            size,
            lh,
            left: metrics.margins.left_pt,
            right_edge: LETTER_WIDTH_PT - metrics.margins.right_pt,
            bottom: LETTER_HEIGHT_PT - metrics.margins.bottom_pt,
            first_top,
            cont_top: continuation_text_top(lh),
        }
    }

    fn piece(&self, kind: ElementKind, text: impl Into<String>, x: f32) -> Piece {
        Piece {
            kind,
            text: text.into(),
            x,
            align: TextAlign::Left,
            underline: false,
        }
    }

    fn width(&self, text: &str) -> f32 {
        text_width_pt(text, self.size)
    }

    fn right_piece(&self, kind: ElementKind, text: impl Into<String>) -> Piece {
        let text = text.into();
        let x = self.right_edge - self.width(&text);
        Piece {
            kind,
            text,
            x,
            align: TextAlign::Right,
            underline: false,
        }
    }

    /// Wrapped rows between `x` and the right margin, every row starting at `x`.
    fn aligned(&self, kind: ElementKind, x: f32, text: &str) -> Vec<Row> {
        let w = self.right_edge - x;
        wrap_text(text, w, w, self.size)
            .into_iter()
            .map(|t| row_of(self.piece(kind, t, x)))
            .collect()
    }

    /// `label` at the left margin, text after it, continuation rows aligned under the text.
    fn hanging(&self, kind: ElementKind, label: &str, text: &str) -> Vec<Row> {
        let x = self.left + self.width(label);
        let mut rows = self.aligned(kind, x, text);
        rows[0].insert(0, self.piece(kind, label, self.left));
        rows
    }

    fn capacity(&self, page: usize) -> usize {
        let top = if page == 0 { self.first_top } else { self.cont_top };
        (((self.bottom - top) / self.lh) + EPS).floor().max(1.0) as usize
    }

    fn top(&self, page: usize) -> f32 {
        if page == 0 { self.first_top } else { self.cont_top }
    }
}

fn row_of(piece: Piece) -> Row {
    if piece.text.is_empty() {
        Vec::new()
    } else {
        vec![piece]
    }
}

// ---------------------------------------------------------------------------------------
// Pagination
// ---------------------------------------------------------------------------------------

struct Flow {
    geo: Geometry,
    pages: Vec<RenderedPage>,
    signatures: Vec<SignatureRect>,
    page: usize,
    row: usize,
}

impl Flow {
    fn new_page(&mut self) {
        let index = self.pages.len();
        self.pages.push(RenderedPage {
            index,
            width_pt: LETTER_WIDTH_PT,
            height_pt: LETTER_HEIGHT_PT,
            is_continuation: index > 0,
            seal: None,
            elements: Vec::new(),
        });
        self.page = index;
        self.row = 0;
    }

    fn emit_rows(&mut self, rows: &[Row], sig_name_row: Option<usize>) {
        for (i, row) in rows.iter().enumerate() {
            let y = self.geo.top(self.page) + self.row as f32 * self.geo.lh;
            for piece in row {
                let width = self.geo.width(&piece.text);
                self.pages[self.page].elements.push(RenderedElement {
                    kind: piece.kind,
                    text: piece.text.clone(),
                    x_pt: piece.x,
                    y_pt: y,
                    baseline_y_pt: y + self.geo.size * FONT_ASCENT_FACTOR,
                    width_pt: width,
                    font_size_pt: self.geo.size,
                    font: FontFace::TimesRoman,
                    align: piece.align,
                    underline: piece.underline,
                });
            }
            if sig_name_row == Some(i) {
                self.signatures.push(SignatureRect {
                    role: SignatureRole::Primary,
                    page_index: self.page,
                    x_pt: SIGNATURE_X_PT,
                    y_pt: y - 3.0 * self.geo.lh,
                    width_pt: self.geo.right_edge - SIGNATURE_X_PT,
                    height_pt: 3.0 * self.geo.lh,
                });
            }
            self.row += 1;
        }
    }

    /// Compact notes sign inline (`(LAST, 19 Feb)`); reserve the 3-line signing space at 4.5"
    /// directly below the last text row (clamped to the bottom margin) for PDF signing.
    fn reserve_signing_space_below_text(&mut self) {
        let height = 3.0 * self.geo.lh;
        let below = self.geo.top(self.page) + self.row as f32 * self.geo.lh;
        let y = below.min(self.geo.bottom - height);
        self.signatures.push(SignatureRect {
            role: SignatureRole::Primary,
            page_index: self.page,
            x_pt: SIGNATURE_X_PT,
            y_pt: y,
            width_pt: self.geo.right_edge - SIGNATURE_X_PT,
            height_pt: height,
        });
    }

    fn place(&mut self, block: Block) {
        let n = block.rows.len();
        if n == 0 {
            return;
        }
        let mut gap = if self.row == 0 { 0 } else { block.gap_before };
        let mut rows: &[Row] = &block.rows;
        let mut name_row = block.sig_name_row;
        let mut min_head = block.min_head;

        loop {
            let cap = self.geo.capacity(self.page);
            if self.row + gap + rows.len() <= cap {
                self.row += gap;
                self.emit_rows(rows, name_row);
                return;
            }

            // Does not fit on the remainder of this page: try to split it.
            let fit = cap.saturating_sub(self.row + gap);
            let first = fit.min(rows.len().saturating_sub(block.min_tail));
            if first >= min_head.max(1) && first < rows.len() {
                self.row += gap;
                self.emit_rows(&rows[..first], name_row.filter(|&r| r < first));
                name_row = name_row.and_then(|r| r.checked_sub(first));
                rows = &rows[first..];
                self.new_page();
                gap = 0;
                min_head = 2;
                continue;
            }

            if self.row == 0 {
                // Already at the top of a fresh page and the block still does not fit
                // (taller than a page): force-split at page capacity.
                let first = cap.min(rows.len()).max(1);
                self.emit_rows(&rows[..first], name_row.filter(|&r| r < first));
                name_row = name_row.and_then(|r| r.checked_sub(first));
                rows = &rows[first..];
                if rows.is_empty() {
                    return;
                }
                self.new_page();
                gap = 0;
                continue;
            }

            self.new_page();
            gap = 0;
        }
    }
}

// ---------------------------------------------------------------------------------------
// Block builders (paragraphs, signature, closing elements)
// ---------------------------------------------------------------------------------------

fn paragraph_blocks(geo: &Geometry, paragraphs: &[mfr_core::Paragraph]) -> Vec<Block> {
    let labels = compute_paragraph_labels(paragraphs);
    let mut text_starts = [0.0_f32; 7];
    let mut x = geo.left;
    for (d, nominal) in NOMINAL_LABELS.iter().enumerate() {
        x += geo.width(nominal) + geo.width(LABEL_SEPARATOR);
        text_starts[d] = x;
    }
    let full_width = geo.right_edge - geo.left;

    paragraphs
        .iter()
        .zip(labels)
        .map(|(p, label)| {
            let depth = usize::from(p.depth).min(6);
            let label_x = if depth == 0 { geo.left } else { text_starts[depth - 1] };
            let text_x = if label.text.is_empty() {
                label_x
            } else {
                label_x + geo.width(&label.text) + geo.width(LABEL_SEPARATOR)
            };
            text_starts[depth] = text_x;

            let rows = wrap_text(p.text.trim(), geo.right_edge - text_x, full_width, geo.size)
                .into_iter()
                .enumerate()
                .map(|(i, t)| {
                    let x = if i == 0 { text_x } else { geo.left };
                    let mut row = row_of(geo.piece(ElementKind::ParagraphText, t, x));
                    if i == 0 && !label.text.is_empty() {
                        let mut lp = geo.piece(ElementKind::ParagraphLabel, &label.text, label_x);
                        lp.underline = label.underlined;
                        row.insert(0, lp);
                    }
                    row
                })
                .collect();
            Block::new(1, rows)
        })
        .collect()
}

/// Signature rows at 4.5": wrapped under the 3rd character of the line above.
fn signature_block(
    geo: &Geometry,
    sig: &SignatureBlock,
    blank_rows_above_name: usize,
    include_org: bool,
) -> Block {
    let texts = [
        Some(sig.name_line.as_str()),
        Some(sig.title_or_office_line.as_str()),
        if include_org { sig.organization_line.as_deref() } else { None },
    ];
    let x = SIGNATURE_X_PT;
    let mut rows: Vec<Row> = Vec::new();

    // The row directly above the name line carries the optional //SIGNED// stamp.
    let mut stamp = Vec::new();
    if sig.electronic_signed_stamp {
        stamp.push(geo.piece(ElementKind::SignedStamp, "//SIGNED//", x));
    }
    rows.push(stamp);
    let name_row = rows.len();

    for text in texts.into_iter().flatten().map(str::trim).filter(|t| !t.is_empty()) {
        let indent: String = text.chars().take(2).collect();
        let cont_x = x + geo.width(&indent);
        for (i, t) in wrap_text(text, geo.right_edge - x, geo.right_edge - cont_x, geo.size)
            .into_iter()
            .enumerate()
        {
            rows.push(row_of(geo.piece(
                ElementKind::SignatureBlock,
                t,
                if i == 0 { x } else { cont_x },
            )));
        }
    }

    let mut block = Block::new(blank_rows_above_name.saturating_sub(1), rows);
    block.sig_name_row = Some(name_row);
    block
}

/// Appends `tail` to `head` as one block (blank rows between them taken from `tail.gap_before`).
fn merge(mut head: Block, tail: Block, min_head: usize) -> Block {
    let tail_start = head.rows.len() + tail.gap_before;
    head.rows
        .extend(std::iter::repeat_n(Vec::new(), tail.gap_before));
    head.rows.extend(tail.rows);
    head.sig_name_row = tail.sig_name_row.map(|r| r + tail_start);
    head.min_head = min_head;
    head.min_tail = tail.min_tail;
    head
}

/// Places `paragraphs` then an optional signature as blocks, keeping the signature with at
/// least the last two text rows (AFH 33-337: a signature block is never alone on a page).
fn text_and_signature(
    geo: &Geometry,
    paragraphs: &[mfr_core::Paragraph],
    sig: Option<Block>,
) -> Vec<Block> {
    let mut blocks = paragraph_blocks(geo, paragraphs);
    let Some(sig) = sig else {
        return blocks;
    };
    let sig_rows = sig.gap_before + sig.rows.len();
    match blocks.pop() {
        Some(last) => {
            let head = last.min_head;
            let mut merged = merge(last, sig, head);
            merged.min_tail = sig_rows + 2;
            blocks.push(merged);
        }
        None => blocks.push(sig),
    }
    blocks
}

fn closing_blocks(geo: &Geometry, doc: &MfrDocument, has_sig: bool) -> Vec<Block> {
    let mut blocks = Vec::new();
    let after_sig = if has_sig { 2 } else { 1 };

    let has_atch = !doc.attachments.is_empty();
    if has_atch {
        let n = doc.attachments.len();
        let mut rows: Vec<Row> = Vec::new();
        if n == 1 {
            rows.push(row_of(geo.piece(ElementKind::Attachments, "Attachment:", geo.left)));
            rows.extend(geo.aligned(
                ElementKind::Attachments,
                geo.left,
                &format_attachment_description(&doc.attachments[0]),
            ));
        } else {
            rows.push(row_of(geo.piece(
                ElementKind::Attachments,
                format!("{n} Attachments:"),
                geo.left,
            )));
            for (i, a) in doc.attachments.iter().enumerate() {
                rows.extend(geo.hanging(
                    ElementKind::Attachments,
                    &format!("{}. ", i + 1),
                    &format_attachment_description(a),
                ));
            }
        }
        blocks.push(Block::new(after_sig, rows).unsplittable());
    }

    let ccs: Vec<String> = doc
        .courtesy_copies
        .iter()
        .filter(|c| !c.recipient.trim().is_empty())
        .map(|c| match c.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(note) => format!("{} {note}", c.recipient.trim()),
            None => c.recipient.trim().to_string(),
        })
        .collect();
    let has_cc = !ccs.is_empty();
    if has_cc {
        let gap = if has_atch || !has_sig { 1 } else { 2 };
        let mut rows = vec![row_of(geo.piece(ElementKind::CourtesyCopies, "cc:", geo.left))];
        for cc in &ccs {
            rows.extend(geo.aligned(ElementKind::CourtesyCopies, geo.left, cc));
        }
        blocks.push(Block::new(gap, rows).unsplittable());
    }

    let dist: Vec<&str> = doc
        .distribution
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let has_dist = !dist.is_empty();
    if has_dist {
        let gap = if has_atch || has_cc || !has_sig { 1 } else { 2 };
        let mut rows = vec![row_of(geo.piece(ElementKind::Distribution, "DISTRIBUTION:", geo.left))];
        for d in dist {
            rows.extend(geo.aligned(ElementKind::Distribution, geo.left, d));
        }
        blocks.push(Block::new(gap, rows).unsplittable());
    }

    if let Some(afd) = doc
        .automated_file_designator
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let prior = has_atch || has_cc || has_dist;
        let gap = if prior || !has_sig { 1 } else { 2 };
        blocks.push(Block::new(gap, geo.aligned(ElementKind::FileDesignator, geo.left, afd)).unsplittable());
    }

    blocks
}

fn references_block(geo: &Geometry, doc: &MfrDocument) -> Option<Block> {
    if doc.references.is_empty() {
        return None;
    }
    let mut rows: Vec<Row> = Vec::new();
    if let [single] = doc.references.as_slice() {
        rows.extend(geo.hanging(
            ElementKind::References,
            "Reference:  ",
            &format_reference_citation(single),
        ));
    } else {
        let label = "References:  ";
        let item_x = geo.left + geo.width(label);
        for (i, r) in doc.references.iter().enumerate() {
            let letter = format!("({}) ", index_to_alpha(i + 1));
            let text_x = item_x + geo.width(&letter);
            let mut item = geo.aligned(ElementKind::References, text_x, &format_reference_citation(r));
            item[0].insert(0, geo.piece(ElementKind::References, letter, item_x));
            if i == 0 {
                item[0].insert(0, geo.piece(ElementKind::References, label, geo.left));
            }
            rows.extend(item);
        }
    }
    Some(Block::new(1, rows).unsplittable())
}

// ---------------------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------------------

fn finish(flow: Flow, metrics: &LayoutMetrics, show_two_page_numbers: bool) -> RenderedDocument {
    let Flow {
        geo,
        mut pages,
        signatures,
        ..
    } = flow;
    renumber_pages(&mut pages, &geo, show_two_page_numbers);
    let page_count = pages.len();
    let mut metrics = metrics.clone();
    metrics.page_count = page_count;
    RenderedDocument {
        pages,
        metrics,
        line_height_pt: geo.lh,
        signatures,
        attachments_on_separate_page: false,
        lines_pulled_for_signature: 0,
    }
}

/// Re-applies the AFH 33-337 page-number rule (page 1 never numbered; mandatory on 3+ pages;
/// optional on 2 pages) after pages were appended.
fn renumber_pages(pages: &mut [RenderedPage], geo: &Geometry, show_two_page_numbers: bool) {
    for page in pages.iter_mut() {
        page.elements.retain(|e| e.kind != ElementKind::PageNumber);
    }
    let count = pages.len();
    if !(count >= 3 || (count == 2 && show_two_page_numbers)) {
        return;
    }
    for page in pages.iter_mut().skip(1) {
        let label = (page.index + 1).to_string();
        let width = text_width_pt(&label, geo.size);
        page.elements.insert(
            0,
            RenderedElement {
                kind: ElementKind::PageNumber,
                text: label,
                x_pt: geo.right_edge - width,
                y_pt: PAGE_NUMBER_TOP_PT,
                baseline_y_pt: PAGE_NUMBER_TOP_PT + geo.size * FONT_ASCENT_FACTOR,
                width_pt: width,
                font_size_pt: geo.size,
                font: FontFace::TimesRoman,
                align: TextAlign::Right,
                underline: false,
            },
        );
    }
}

/// Lays out an explanatory-note or compact-note MFR: no letterhead, no `SUBJECT:`.
///
/// `metrics` come from the main layout (dynamic margins and font size).
pub(crate) fn layout_note(doc: &MfrDocument, metrics: &LayoutMetrics) -> RenderedDocument {
    let geo = Geometry::new(metrics, NOTE_TOP_PT);
    let mut flow = Flow {
        geo,
        pages: Vec::new(),
        signatures: Vec::new(),
        page: 0,
        row: 0,
    };
    flow.new_page();

    let mut blocks: Vec<Block> = Vec::new();
    if doc.kind == mfr_core::DocumentKind::MfrCompactNote {
        blocks.push(compact_note_block(&geo, doc));
    } else {
        // `MEMO FOR RECORD` (or `MR ATTACHED` / `MR ON REVERSE`) flush left, short date flush right.
        let short_date = format_date(doc.date, DateFormat::MilitaryShort);
        let header = vec![
            geo.piece(ElementKind::MemorandumFor, explanatory_header(doc), geo.left),
            geo.right_piece(ElementKind::Date, short_date),
        ];
        blocks.push(Block::new(0, vec![header]).unsplittable());
        blocks.extend(references_block(&geo, doc));

        let sig = doc
            .signature
            .as_ref()
            .map(|s| signature_block(&geo, s, 2, false));
        let has_sig = sig.is_some();
        blocks.extend(text_and_signature(&geo, &doc.paragraphs, sig));
        blocks.extend(closing_blocks(&geo, doc, has_sig));
    }
    if doc.kind == mfr_core::DocumentKind::MfrCompactNote
        && let Some(afd) = doc.automated_file_designator.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        blocks.push(Block::new(1, geo.aligned(ElementKind::FileDesignator, geo.left, afd)).unsplittable());
    }

    for block in blocks {
        flow.place(block);
    }
    if doc.kind == mfr_core::DocumentKind::MfrCompactNote && doc.signature.is_some() {
        flow.reserve_signing_space_below_text();
    }
    finish(flow, metrics, doc.show_page_numbers_on_two_page)
}

fn compact_note_block(geo: &Geometry, doc: &MfrDocument) -> Block {
    let body = doc
        .paragraphs
        .iter()
        .map(|p| p.text.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let short_date = doc.date.format("%-d %b").to_string();
    let last_name = doc
        .signature
        .as_ref()
        .map(|s| extract_last_name(&s.name_line))
        .unwrap_or_default();
    let signoff = if last_name.is_empty() {
        format!("({short_date})")
    } else {
        format!("({last_name}, {short_date})")
    };
    let full = if body.is_empty() {
        format!("MR:  {signoff}")
    } else {
        format!("MR:  {body} {signoff}")
    };
    // Every line flush with the left margin.
    let w = geo.right_edge - geo.left;
    let rows = wrap_text(&full, w, w, geo.size)
        .into_iter()
        .map(|t| row_of(geo.piece(ElementKind::ParagraphText, t, geo.left)))
        .collect();
    Block::new(0, rows)
}

/// Appends every [`IndorsementBlock`] of `doc` to `rendered` on the second line below the last
/// element of the preceding page content (AFH 33-337 p. 182), flowing to new pages as needed.
pub(crate) fn append_indorsements(rendered: &mut RenderedDocument, doc: &MfrDocument) {
    if doc.indorsements.is_empty() || rendered.pages.is_empty() {
        return;
    }
    let metrics = rendered.metrics.clone();
    let first_top = metrics.margins.top_to_date_pt;
    let geo = Geometry::new(&metrics, first_top);

    let last_page = rendered.pages.len() - 1;
    let used_rows = {
        let top = geo.top(last_page);
        rendered.pages[last_page]
            .elements
            .iter()
            .filter(|e| {
                !matches!(
                    e.kind,
                    ElementKind::LetterheadDepartment
                        | ElementKind::LetterheadOrganization
                        | ElementKind::PageNumber
                )
            })
            .map(|e| (((e.y_pt - top) / geo.lh) + 0.5).floor().max(0.0) as usize + 1)
            .max()
            .unwrap_or(0)
    };

    let mut flow = Flow {
        geo,
        pages: std::mem::take(&mut rendered.pages),
        signatures: std::mem::take(&mut rendered.signatures),
        page: last_page,
        row: used_rows,
    };

    for ind in &doc.indorsements {
        for block in indorsement_blocks(&geo, ind, doc.date_format) {
            flow.place(block);
        }
    }

    let mut metrics_out = metrics;
    metrics_out.page_count = flow.pages.len();
    let attachments_on_separate_page = rendered.attachments_on_separate_page;
    let pulled = rendered.lines_pulled_for_signature;
    let mut out = finish(flow, &metrics_out, doc.show_page_numbers_on_two_page);
    out.attachments_on_separate_page = attachments_on_separate_page;
    out.lines_pulled_for_signature = pulled;
    *rendered = out;
}

fn indorsement_blocks(geo: &Geometry, ind: &IndorsementBlock, date_format: DateFormat) -> Vec<Block> {
    let ordinal = format_ordinal(ind.number);
    let office = ind.office_symbol.trim();
    let left_hdr = if office.is_empty() {
        format!("{ordinal} Ind")
    } else {
        format!("{ordinal} Ind, {office}")
    };

    // `1st Ind, OFFICE` flush left with the date flush right, 2nd line below the prior element.
    let mut head_rows: Vec<Row> = vec![vec![
        geo.piece(ElementKind::MemorandumFor, left_hdr, geo.left),
        geo.right_piece(ElementKind::Date, format_date(ind.date, date_format)),
    ]];
    let mem_for = ind.memorandum_for.trim();
    if !mem_for.is_empty() {
        head_rows.push(Vec::new());
        head_rows.extend(geo.hanging(ElementKind::MemorandumFor, "MEMORANDUM FOR  ", mem_for));
    }
    let head = Block::new(1, head_rows);

    let sig = ind
        .signature
        .as_ref()
        .map(|s| signature_block(geo, s, 4, true));
    let mut body = text_and_signature(geo, &ind.paragraphs, sig);

    // Keep the header with the first two rows of text (never a header alone at a page bottom).
    let head_len = head.rows.len();
    let mut out = Vec::new();
    if body.is_empty() {
        out.push(head.unsplittable());
    } else {
        let first = body.remove(0);
        out.push(merge(head, first, head_len + 1 + 2));
        out.extend(body);
    }
    out
}
