//! Paper-first, direct-manipulation WYSIWYG document canvas (Tasker 21).
//!
//! The canvas paints [`mfr_layout::RenderedDocument`] — the exact geometry the PDF exporter
//! uses — as big, centered US Letter sheets. Every laid-out element belongs to a [`Block`]
//! (Date, `SUBJECT:`, a body paragraph, the signature block, …). Clicking a block swaps its
//! printed lines for borderless, paper-transparent Times New Roman [`TextInput`]s positioned on
//! the same baseline grid, so editing happens right on the sheet. Content below the active block
//! reflows live while typing (the layout is recomputed on every keystroke).
//!
//! Structure controls float in the gutters *outside* the paper so the sheet itself stays clean:
//! reorder / indent / outdent / add / remove paragraphs (AFH 33-337 depth rules enforced by
//! `mfr-core`), reorder references and attachments, toggle optional blocks, quick "Pick Person"
//! signatures, and one-click Tongue & Quill lint fixes next to the offending element.
//!
//! The pure helpers at the top (element → block mapping, block geometry, click-to-cursor
//! mapping, list reordering, optional block insertion) are unit-tested without GPUI.

use std::cell::RefCell;
use std::rc::Rc;

use chrono::Local;
use gpui::{
    App, BoxShadow, Context, Div, Entity, FontWeight, Focusable, Hsla, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, Stateful, Subscription, WeakEntity, Window,
    canvas, div, hsla, img, point, prelude::*, px,
};
use mfr_core::{
    AttachmentItem, CourtesyCopyItem, DateFormat, LetterheadMode, MfrDocument, OriginAddress,
    PersonRecord, ReferenceItem, SignatureBlock,
};
use mfr_layout::{
    DUAL_SIGNATURE_GUTTER_PT, ElementKind, FontFace, LETTER_HEIGHT_PT, LETTER_WIDTH_PT,
    RenderedDocument, RenderedElement, SIGNATURE_X_PT, line_height_pt, single_signature_x_pt,
    text_width_pt,
};
use mfr_lint::{Diagnostic, DiagnosticTarget, Severity, apply_fix};
use uuid::Uuid;

use crate::editor::{self, Field, FocusTarget, empty_signature};
use crate::modals::people::InsertTarget;
use crate::preview::{self, GUTTER_PX};
use crate::text_input::{InputColors, TextInput, TextInputEvent};
use crate::theme::Theme;
use crate::workspace::WorkspaceView;

// ---------------------------------------------------------------------------
// Pure model: blocks, geometry, click mapping, structure edits
// ---------------------------------------------------------------------------

/// An editable region of the memorandum as it appears on paper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Block {
    Letterhead,
    Date,
    MemoFor,
    Attention,
    From,
    Subject,
    References,
    /// Body paragraph, tracked by id so focus survives renumbering and reordering.
    Paragraph(Uuid),
    Authority,
    Signature,
    JuniorSignature,
    Attachments,
    CourtesyCopies,
    Distribution,
}

/// Optional AFH 33-337 blocks offered in the "Add to memo" strip under the last sheet.
pub const OPTIONAL_BLOCKS: [Block; 9] = [
    Block::Attention,
    Block::From,
    Block::References,
    Block::Authority,
    Block::Signature,
    Block::JuniorSignature,
    Block::Attachments,
    Block::CourtesyCopies,
    Block::Distribution,
];

/// One editable text source inside a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputRef {
    Field(Field),
    Paragraph(Uuid),
}

impl Block {
    /// Heading/closing fields edited inline for this block (empty for paragraphs).
    pub fn fields(self) -> &'static [Field] {
        match self {
            Block::Letterhead => &[Field::DepartmentLine, Field::OrganizationLine],
            Block::Date => &[Field::Date],
            Block::MemoFor => &[Field::MemoFor],
            Block::Attention => &[Field::Attention],
            Block::From => &[Field::FromOrg, Field::FromStreet, Field::FromCity],
            Block::Subject => &[Field::Subject],
            Block::References => &[Field::References],
            Block::Paragraph(_) => &[],
            Block::Authority => &[Field::Authority],
            Block::Signature => &[Field::SigName, Field::SigTitle, Field::SigOrg],
            Block::JuniorSignature => &[Field::DualName, Field::DualTitle, Field::DualOrg],
            Block::Attachments => &[Field::Attachments],
            Block::CourtesyCopies => &[Field::CourtesyCopies],
            Block::Distribution => &[Field::Distribution],
        }
    }

    /// Every input of this block, in visual order.
    pub fn inputs(self) -> Vec<InputRef> {
        match self {
            Block::Paragraph(id) => vec![InputRef::Paragraph(id)],
            b => b.fields().iter().map(|&f| InputRef::Field(f)).collect(),
        }
    }

    /// Short human name (gutter strip, insert chips).
    pub fn label(self) -> &'static str {
        match self {
            Block::Letterhead => "Letterhead",
            Block::Date => "Date",
            Block::MemoFor => "MEMORANDUM FOR",
            Block::Attention => "ATTENTION:",
            Block::From => "FROM:",
            Block::Subject => "SUBJECT:",
            Block::References => "References",
            Block::Paragraph(_) => "Paragraph",
            Block::Authority => "Authority Line",
            Block::Signature => "Signature Block",
            Block::JuniorSignature => "Dual Signature",
            Block::Attachments => "Attachments",
            Block::CourtesyCopies => "cc:",
            Block::Distribution => "DISTRIBUTION:",
        }
    }

    /// Whether a lint diagnostic points at this block.
    pub fn matches_target(self, target: &DiagnosticTarget) -> bool {
        match (self, target) {
            (Block::Paragraph(id), DiagnosticTarget::Paragraph(t)) => id == *t,
            (Block::Signature, DiagnosticTarget::Signature) => true,
            (Block::Attachments, DiagnosticTarget::Attachment(_)) => true,
            (b, DiagnosticTarget::Header(h)) => b
                .fields()
                .first()
                .and_then(|f| f.header_key())
                .is_some_and(|k| k.eq_ignore_ascii_case(h)),
            _ => false,
        }
    }

    /// Block a diagnostic target lives on.
    pub fn for_target(target: &DiagnosticTarget, doc: &MfrDocument) -> Option<Block> {
        let mut candidates = vec![
            Block::Date,
            Block::MemoFor,
            Block::Attention,
            Block::From,
            Block::Subject,
            Block::References,
            Block::Signature,
            Block::Attachments,
            Block::CourtesyCopies,
            Block::Distribution,
        ];
        candidates.extend(doc.paragraphs.iter().map(|p| Block::Paragraph(p.id)));
        candidates.into_iter().find(|b| b.matches_target(target))
    }

    /// Whether the block currently holds content in `doc` (i.e. appears on paper).
    pub fn present(self, doc: &MfrDocument) -> bool {
        match self {
            Block::Letterhead => doc.letterhead.mode == LetterheadMode::ComputerGenerated,
            Block::Date | Block::MemoFor | Block::Subject => true,
            Block::Attention => doc.attention.as_deref().is_some_and(|s| !s.trim().is_empty()),
            Block::From => !doc.kind.omits_from_line() && doc.from.is_some(),
            Block::References => !doc.references.is_empty(),
            Block::Paragraph(id) => doc.paragraphs.iter().any(|p| p.id == id),
            Block::Authority => doc
                .authority_line
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()),
            Block::Signature => doc.signature.is_some(),
            Block::JuniorSignature => doc.dual_signature_left.is_some(),
            Block::Attachments => !doc.attachments.is_empty(),
            Block::CourtesyCopies => !doc.courtesy_copies.is_empty(),
            Block::Distribution => !doc.distribution.is_empty(),
        }
    }

    /// Whether the block may be added to this kind of document right now.
    pub fn insertable(self, doc: &MfrDocument) -> bool {
        if self.present(doc) {
            return false;
        }
        match self {
            // FROM: and the authority line are Official Memo elements (SPEC §2.1, §2.5).
            Block::From | Block::Authority => !doc.kind.omits_from_line(),
            Block::JuniorSignature => doc.signature.is_some(),
            b => OPTIONAL_BLOCKS.contains(&b),
        }
    }

    /// Whether the gutter offers a remove (`×`) control.
    pub fn removable(self, doc: &MfrDocument) -> bool {
        match self {
            Block::Attention
            | Block::References
            | Block::Authority
            | Block::Signature
            | Block::JuniorSignature
            | Block::Attachments
            | Block::CourtesyCopies
            | Block::Distribution => true,
            // FROM: is required on Official Memos; only removable where AFH 33-337 omits it.
            Block::From => doc.kind.omits_from_line(),
            Block::Paragraph(_) => doc.paragraphs.len() > 1,
            _ => false,
        }
    }

    /// Removes an optional block (or paragraph) from the document.
    pub fn remove(self, doc: &mut MfrDocument) -> bool {
        if !self.removable(doc) {
            return false;
        }
        match self {
            Block::Attention => doc.attention = None,
            Block::From => doc.from = None,
            Block::References => doc.references.clear(),
            Block::Authority => doc.authority_line = None,
            Block::Signature => {
                doc.signature = None;
                doc.dual_signature_left = None;
            }
            Block::JuniorSignature => doc.dual_signature_left = None,
            Block::Attachments => doc.attachments.clear(),
            Block::CourtesyCopies => doc.courtesy_copies.clear(),
            Block::Distribution => doc.distribution.clear(),
            Block::Paragraph(id) => {
                let Some(idx) = doc.paragraphs.iter().position(|p| p.id == id) else {
                    return false;
                };
                return doc.delete_paragraph(idx);
            }
            _ => return false,
        }
        true
    }

    /// Adds an optional block with starter content so it immediately appears on paper.
    /// Returns `true` when the content is a placeholder the user should type over.
    pub fn insert(self, doc: &mut MfrDocument, author: Option<&PersonRecord>) -> bool {
        let id = Uuid::new_v4;
        match self {
            Block::Attention => {
                doc.attention = Some("RANK NAME".into());
                true
            }
            Block::From => {
                doc.from = Some(author.map(PersonRecord::to_origin_address).unwrap_or(
                    OriginAddress {
                        org_symbol: "ORG/SYMBOL".into(),
                        street_address: None,
                        city_state_zip: None,
                    },
                ));
                author.is_none()
            }
            Block::References => {
                doc.references.push(ReferenceItem {
                    id: id(),
                    citation: "AFI 33-360, Publications and Forms Management".into(),
                    notal: false,
                });
                true
            }
            Block::Authority => {
                doc.authority_line = Some("FOR THE COMMANDER".into());
                false
            }
            Block::Signature => {
                doc.signature = Some(match author {
                    Some(p) => p.to_signature_block(doc.kind),
                    None => starter_signature(),
                });
                author.is_none()
            }
            Block::JuniorSignature => {
                doc.dual_signature_left = Some(starter_signature());
                true
            }
            Block::Attachments => {
                doc.attachments.push(AttachmentItem {
                    id: id(),
                    description: "Attachment Description".into(),
                    classification: None,
                    copies: None,
                    separate_cover: false,
                    notal: false,
                });
                true
            }
            Block::CourtesyCopies => {
                doc.courtesy_copies.push(CourtesyCopyItem {
                    id: id(),
                    recipient: "ORG/SYMBOL".into(),
                    note: None,
                });
                true
            }
            Block::Distribution => {
                doc.distribution.push("ORG/SYMBOL".into());
                true
            }
            _ => false,
        }
    }
}

fn starter_signature() -> SignatureBlock {
    SignatureBlock {
        name_line: "FIRST M. LAST, Rank, USAF".into(),
        title_or_office_line: "Duty Title".into(),
        ..empty_signature()
    }
}

/// Every editable input of `doc` in reading order (drives Tab / Enter / arrow navigation).
pub fn input_order(doc: &MfrDocument) -> Vec<(Block, InputRef)> {
    let mut blocks = vec![
        Block::Letterhead,
        Block::Date,
        Block::MemoFor,
        Block::Attention,
        Block::From,
        Block::Subject,
        Block::References,
    ];
    blocks.extend(doc.paragraphs.iter().map(|p| Block::Paragraph(p.id)));
    blocks.extend([
        Block::Authority,
        Block::JuniorSignature,
        Block::Signature,
        Block::Attachments,
        Block::CourtesyCopies,
        Block::Distribution,
    ]);
    blocks
        .into_iter()
        .filter(|b| b.present(doc))
        .flat_map(|b| b.inputs().into_iter().map(move |i| (b, i)))
        .collect()
}

/// Block owning a laid-out element. `paragraph` is the 0-based paragraph index the element
/// belongs to. Page numbers and the file designator are not editable on the sheet.
pub fn block_for_element(el: &RenderedElement, paragraph: usize, doc: &MfrDocument) -> Option<Block> {
    Some(match el.kind {
        ElementKind::LetterheadDepartment | ElementKind::LetterheadOrganization => Block::Letterhead,
        ElementKind::Date => Block::Date,
        ElementKind::MemorandumFor => Block::MemoFor,
        ElementKind::Attention => Block::Attention,
        ElementKind::From => Block::From,
        ElementKind::Subject => Block::Subject,
        ElementKind::References => Block::References,
        ElementKind::ParagraphLabel | ElementKind::ParagraphText => {
            Block::Paragraph(doc.paragraphs.get(paragraph)?.id)
        }
        ElementKind::AuthorityLine => Block::Authority,
        // A lone signer's block may sit left of 4.5" (long name), so only a dual layout tells
        // the junior stamp from the primary one.
        ElementKind::SignedStamp
            if doc.dual_signature_left.is_some() && el.x_pt < SIGNATURE_X_PT - 1.0 =>
        {
            Block::JuniorSignature
        }
        ElementKind::SignedStamp | ElementKind::SignatureBlock => Block::Signature,
        ElementKind::JuniorSignatureBlock => Block::JuniorSignature,
        ElementKind::Attachments => Block::Attachments,
        ElementKind::CourtesyCopies => Block::CourtesyCopies,
        ElementKind::Distribution => Block::Distribution,
        ElementKind::FileDesignator | ElementKind::PageNumber => return None,
    })
}

/// Block of every element, per page. Paragraph indices follow the running label count
/// (a lone, unnumbered paragraph is index 0 throughout).
pub fn element_blocks(rendered: &RenderedDocument, doc: &MfrDocument) -> Vec<Vec<Option<Block>>> {
    let mut labels_seen = 0usize;
    rendered
        .pages
        .iter()
        .map(|page| {
            page.elements
                .iter()
                .map(|el| {
                    if el.kind == ElementKind::ParagraphLabel {
                        labels_seen += 1;
                    }
                    block_for_element(el, labels_seen.saturating_sub(1), doc)
                })
                .collect()
        })
        .collect()
}

/// Bounding box (points) of one block on one page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockGeom {
    pub block: Block,
    pub page: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// Unions element boxes into one rectangle per (block, page). Empty paragraphs that produced no
/// ink get a one-line slot after the previous paragraph so they stay clickable.
pub fn block_geoms(
    rendered: &RenderedDocument,
    map: &[Vec<Option<Block>>],
    doc: &MfrDocument,
) -> Vec<BlockGeom> {
    let mut out: Vec<BlockGeom> = Vec::new();
    for (page, blocks) in rendered.pages.iter().zip(map) {
        for (el, block) in page.elements.iter().zip(blocks) {
            let Some(block) = *block else { continue };
            let (x0, y0) = (el.x_pt, el.y_pt);
            let (x1, y1) = (el.x_pt + el.width_pt, el.y_pt + line_height_pt(el.font_size_pt));
            match out.iter_mut().find(|g| g.block == block && g.page == page.index) {
                Some(g) => {
                    g.x0 = g.x0.min(x0);
                    g.y0 = g.y0.min(y0);
                    g.x1 = g.x1.max(x1);
                    g.y1 = g.y1.max(y1);
                }
                None => out.push(BlockGeom { block, page: page.index, x0, y0, x1, y1 }),
            }
        }
    }

    // Fallback slots for paragraphs without any laid-out element (e.g. a lone empty paragraph).
    let lh = rendered.line_height_pt;
    let margins = rendered.metrics.margins;
    for (i, p) in doc.paragraphs.iter().enumerate() {
        let block = Block::Paragraph(p.id);
        if out.iter().any(|g| g.block == block) {
            continue;
        }
        let anchor = doc.paragraphs[..i]
            .iter()
            .rev()
            .find_map(|q| out.iter().rfind(|g| g.block == Block::Paragraph(q.id)))
            .or_else(|| {
                out.iter()
                    .filter(|g| g.page == 0 && matches!(g.block, Block::Subject | Block::References))
                    .max_by(|a, b| a.y1.total_cmp(&b.y1))
            })
            .copied();
        let (page, y0) = anchor.map_or((0, margins.top_to_date_pt + 6.0 * lh), |a| (a.page, a.y1 + lh));
        out.push(BlockGeom {
            block,
            page,
            x0: margins.left_pt,
            y0,
            x1: LETTER_WIDTH_PT - margins.right_pt,
            y1: y0 + lh,
        });
    }
    out
}

/// Resolves a click on blank paper (between or below printed blocks) to the block that should
/// start editing, Word / Google Docs style: inside a block's box edits it; in a gap the nearer
/// neighbour wins; below the final paragraph (nearer to it than to any closing block) lands
/// the caret at the end of that last paragraph so the user can just click and write.
/// Returns the block and whether the caret goes to the end of its text.
pub fn blank_click_block(geoms: &[BlockGeom], page: usize, y_pt: f32, doc: &MfrDocument) -> Option<(Block, bool)> {
    let on_page = || geoms.iter().filter(move |g| g.page == page);
    if let Some(g) = on_page().find(|g| g.y0 <= y_pt && y_pt <= g.y1) {
        return Some((g.block, false));
    }
    let above = on_page().filter(|g| g.y1 < y_pt).max_by(|a, b| a.y1.total_cmp(&b.y1));
    let below = on_page().filter(|g| g.y0 > y_pt).min_by(|a, b| a.y0.total_cmp(&b.y0));
    let last_para = doc.paragraphs.last().map(|p| Block::Paragraph(p.id));
    let at_end = |g: &BlockGeom| (g.block, matches!(g.block, Block::Paragraph(_)));
    match (above, below) {
        // Below the final paragraph with nothing printed underneath (or nearer to it than
        // to the closing block): caret at the end of the body, ready to keep writing.
        (Some(a), b) if Some(a.block) == last_para && b.is_none_or(|b| y_pt - a.y1 <= b.y0 - y_pt) => {
            Some((a.block, true))
        }
        (Some(a), Some(b)) => Some(if y_pt - a.y1 <= b.y0 - y_pt { at_end(a) } else { (b.block, false) }),
        (Some(a), None) => Some(at_end(a)),
        (None, Some(b)) => Some((b.block, false)),
        (None, None) => last_para.map(|b| (b, true)),
    }
}

/// One row of the inline editing overlay (points, relative to the sheet).
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayRow {
    /// Static (non-editable) text printed before the input, e.g. `SUBJECT:  ` or `a.`.
    pub label: Option<(String, f32, bool)>,
    pub input_x: f32,
    pub right: f32,
    pub input: Option<InputRef>,
    /// Copperplate Gothic Bold size for letterhead rows.
    pub copperplate: Option<f32>,
}

impl OverlayRow {
    fn input(input: InputRef, x: f32, right: f32) -> Self {
        Self { label: None, input_x: x, right, input: Some(input), copperplate: None }
    }

    fn labeled(label: &str, left: f32, input: InputRef, size: f32, right: f32) -> Self {
        Self {
            label: Some((label.to_string(), left, false)),
            input_x: left + text_width_pt(label, size),
            right,
            input: Some(input),
            copperplate: None,
        }
    }

    fn heading(text: &str, left: f32) -> Self {
        Self {
            label: Some((text.to_string(), left, false)),
            input_x: left,
            right: left,
            input: None,
            copperplate: None,
        }
    }
}

/// Lays out the inline editors for `block`, mirroring the AFH 33-337 positions the layout
/// engine uses (labels at the left margin, values on the hanging indent, signature at 4.5").
pub fn overlay_rows(
    block: Block,
    doc: &MfrDocument,
    els: &[&RenderedElement],
    left: f32,
    right_edge: f32,
    size: f32,
) -> Vec<OverlayRow> {
    let f = InputRef::Field;
    let page_right = LETTER_WIDTH_PT - 18.0;
    let memo_label = "MEMORANDUM FOR  ";
    match block {
        Block::Letterhead => [
            (ElementKind::LetterheadDepartment, Field::DepartmentLine, 12.0),
            (ElementKind::LetterheadOrganization, Field::OrganizationLine, 10.5),
        ]
        .into_iter()
        .map(|(kind, field, pt)| {
            let (x, w) = els
                .iter()
                .find(|e| e.kind == kind)
                .map_or((LETTER_WIDTH_PT / 2.0 - 120.0, 240.0), |e| (e.x_pt, e.width_pt));
            OverlayRow {
                label: None,
                input_x: x,
                right: (x + w + 72.0).min(page_right),
                input: Some(f(field)),
                copperplate: Some(pt),
            }
        })
        .collect(),
        Block::Date => {
            let x = els.first().map_or(right_edge - 100.0, |e| e.x_pt);
            vec![OverlayRow::input(f(Field::Date), x, page_right)]
        }
        Block::MemoFor => vec![OverlayRow::labeled(memo_label, left, f(Field::MemoFor), size, right_edge)],
        Block::Attention => {
            let x = left + text_width_pt(memo_label, size);
            vec![OverlayRow::input(f(Field::Attention), x, right_edge)]
        }
        Block::From => {
            let mut rows = vec![OverlayRow::labeled("FROM:  ", left, f(Field::FromOrg), size, right_edge)];
            let x = rows[0].input_x;
            rows.push(OverlayRow::input(f(Field::FromStreet), x, right_edge));
            rows.push(OverlayRow::input(f(Field::FromCity), x, right_edge));
            rows
        }
        Block::Subject => vec![OverlayRow::labeled("SUBJECT:  ", left, f(Field::Subject), size, right_edge)],
        Block::References => {
            let label = if doc.references.len() == 1 { "Reference:  " } else { "References:  " };
            vec![OverlayRow::labeled(label, left, f(Field::References), size, right_edge)]
        }
        Block::Paragraph(id) => {
            let label = els.iter().find(|e| e.kind == ElementKind::ParagraphLabel);
            let text_x = els
                .iter()
                .find(|e| e.kind == ElementKind::ParagraphText)
                .map(|e| e.x_pt)
                .or_else(|| label.map(|l| l.x_pt + l.width_pt + text_width_pt("  ", size)))
                .unwrap_or(left);
            vec![OverlayRow {
                label: label.map(|l| (l.text.clone(), l.x_pt, l.underline)),
                input_x: text_x,
                right: right_edge,
                input: Some(InputRef::Paragraph(id)),
                copperplate: None,
            }]
        }
        Block::Authority => {
            let x = signature_column_x(doc, left, right_edge, size);
            vec![OverlayRow::input(f(Field::Authority), x, right_edge)]
        }
        Block::Signature | Block::JuniorSignature => {
            // Exactly the columns the layout prints: the primary one runs from its (possibly
            // shifted) x to the right margin, the junior one from the left margin to the
            // gutter before 4.5", so editing never overflows the paper or the other signer.
            let (x, right) = if block == Block::Signature {
                (signature_column_x(doc, left, right_edge, size), right_edge)
            } else {
                (left, SIGNATURE_X_PT - DUAL_SIGNATURE_GUTTER_PT)
            };
            block.fields().iter().map(|&fd| OverlayRow::input(f(fd), x, right)).collect()
        }
        Block::Attachments => {
            let n = doc.attachments.len();
            let heading = if n == 1 { "Attachment:".to_string() } else { format!("{n} Attachments:") };
            vec![
                OverlayRow::heading(&heading, left),
                OverlayRow::input(f(Field::Attachments), left, right_edge),
            ]
        }
        Block::CourtesyCopies => vec![
            OverlayRow::heading("cc:", left),
            OverlayRow::input(f(Field::CourtesyCopies), left, right_edge),
        ],
        Block::Distribution => vec![
            OverlayRow::heading("DISTRIBUTION:", left),
            OverlayRow::input(f(Field::Distribution), left, right_edge),
        ],
    }
}

/// Left edge of the primary signature column / authority line, mirroring the layout engine: 4.5",
/// or left of it when a lone signer's long name line needs the room (AFH 33-337 p. 171).
/// Notes sign with the last name only and always at 4.5".
fn signature_column_x(doc: &MfrDocument, left: f32, right_edge: f32, size: f32) -> f32 {
    let note = matches!(
        doc.kind,
        mfr_core::DocumentKind::MfrExplanatoryNote | mfr_core::DocumentKind::MfrCompactNote
    );
    match (&doc.signature, &doc.dual_signature_left) {
        (Some(sig), None) if !note => single_signature_x_pt(&sig.name_line, left, right_edge, size),
        _ => SIGNATURE_X_PT,
    }
}

/// Current editable text of an input.
pub fn input_text(input: InputRef, doc: &MfrDocument) -> String {
    match input {
        InputRef::Field(f) => f.read(doc),
        InputRef::Paragraph(id) => doc
            .paragraphs
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.text.clone())
            .unwrap_or_default(),
    }
}

/// ASCII case-insensitive substring search (byte offsets stay valid for both strings).
fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    hay.to_ascii_uppercase().find(&needle.to_ascii_uppercase())
}

/// Byte offset within `text` closest to `dx` points from its left edge.
pub fn offset_for_x(text: &str, dx: f32, size: f32) -> usize {
    let mut x = 0.0;
    for (i, c) in text.char_indices() {
        let w = text_width_pt(c.encode_utf8(&mut [0; 4]), size);
        if dx < x + w / 2.0 {
            return i;
        }
        x += w;
    }
    text.len()
}

/// Maps a click at `(x_pt, y_pt)` on a block's printed lines back to the input and byte offset
/// under the pointer, so the caret lands exactly where the user clicked on paper.
pub fn click_target(
    block: Block,
    doc: &MfrDocument,
    els: &[&RenderedElement],
    x_pt: f32,
    y_pt: f32,
) -> Option<(InputRef, usize)> {
    let sources: Vec<(InputRef, String)> = block
        .inputs()
        .into_iter()
        .map(|i| (i, input_text(i, doc)))
        .collect();
    let first = sources.first()?.clone();
    let fallback = (first.0, first.1.len());

    // Label pieces (e.g. `SUBJECT:  `, `(a) `, `1.`) share a line with a value piece to their right.
    let is_label = |e: &RenderedElement| {
        e.kind == ElementKind::ParagraphLabel
            || els
                .iter()
                .any(|o| (o.y_pt - e.y_pt).abs() < 0.1 && o.x_pt > e.x_pt + 0.1 && o.kind == e.kind)
    };

    // Walk the printed value lines in order, locating each inside the source text.
    let mut src = 0usize;
    let mut pos = 0usize;
    let mut located: Vec<(usize, Option<(usize, usize)>)> = Vec::new();
    for (i, e) in els.iter().enumerate() {
        if is_label(e) {
            continue;
        }
        let mut found = None;
        for (s_idx, (_, text)) in sources.iter().enumerate().skip(src) {
            let from = if s_idx == src { pos } else { 0 };
            if let Some(k) = text.get(from..).and_then(|rest| find_ci(rest, &e.text)) {
                found = Some((s_idx, from + k));
                src = s_idx;
                pos = from + k + e.text.len();
                break;
            }
        }
        located.push((i, found));
    }

    // Pick the printed line under the pointer (nearest by y, then x).
    let hit = els
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = (y_pt - (a.y_pt + line_height_pt(a.font_size_pt) / 2.0)).abs();
            let db = (y_pt - (b.y_pt + line_height_pt(b.font_size_pt) / 2.0)).abs();
            da.total_cmp(&db).then_with(|| {
                let xa = (x_pt - (a.x_pt + a.width_pt / 2.0)).abs();
                let xb = (x_pt - (b.x_pt + b.width_pt / 2.0)).abs();
                xa.total_cmp(&xb)
            })
        })
        .map(|(i, _)| i);
    let Some(hit) = hit else { return Some(fallback) };
    let el = els[hit];
    let line_hit = if is_label(el) {
        // Clicked a label: jump to the start of the value on that line.
        located.iter().find(|(i, _)| (els[*i].y_pt - el.y_pt).abs() < 0.1)
    } else {
        located.iter().find(|(i, _)| *i == hit)
    };
    match line_hit {
        Some(&(i, Some((s_idx, start)))) => {
            let e = els[i];
            let within = if is_label(el) {
                0
            } else {
                offset_for_x(&e.text, x_pt - e.x_pt, e.font_size_pt)
            };
            let (input, text) = &sources[s_idx];
            let mut off = (start + within).min(text.len());
            while !text.is_char_boundary(off) {
                off -= 1;
            }
            Some((*input, off))
        }
        _ => Some(fallback),
    }
}

/// Index of the list item (non-empty line) containing byte `offset` of `text`.
pub fn item_index_at(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    let line_no = text.as_bytes()[..offset].iter().filter(|&&b| b == b'\n').count();
    text.lines().take(line_no).filter(|l| !l.trim().is_empty()).count()
}

/// Byte offset where list item `idx` starts in a `\n`-joined list.
pub fn item_start(text: &str, idx: usize) -> usize {
    text.split('\n').take(idx).map(|l| l.len() + 1).sum::<usize>().min(text.len())
}

/// Moves a list item (addressee, reference, attachment, cc, distribution) up or down one
/// position. Attachments keep their per-item metadata and are renumbered by the layout in the
/// new order of mention. Returns the item's new index.
pub fn move_list_item(doc: &mut MfrDocument, field: Field, idx: usize, up: bool) -> Option<usize> {
    fn swap<T>(v: &mut [T], i: usize, up: bool) -> Option<usize> {
        let j = if up { i.checked_sub(1)? } else { i + 1 };
        (i < v.len() && j < v.len()).then(|| {
            v.swap(i, j);
            j
        })
    }
    match field {
        Field::MemoFor => swap(&mut doc.memorandum_for, idx, up),
        Field::References => swap(&mut doc.references, idx, up),
        Field::Attachments => swap(&mut doc.attachments, idx, up),
        Field::CourtesyCopies => swap(&mut doc.courtesy_copies, idx, up),
        Field::Distribution => swap(&mut doc.distribution, idx, up),
        _ => None,
    }
}

/// Lists whose items can be reordered from the gutter / `Alt+↑↓`.
pub fn is_reorderable_list(field: Field) -> bool {
    matches!(
        field,
        Field::MemoFor | Field::References | Field::Attachments | Field::CourtesyCopies | Field::Distribution
    )
}

pub fn next_date_format(fmt: DateFormat) -> DateFormat {
    match fmt {
        DateFormat::MilitaryLong => DateFormat::MilitaryShort,
        DateFormat::MilitaryShort => DateFormat::Civilian,
        DateFormat::Civilian => DateFormat::MilitaryLong,
    }
}

pub fn next_letterhead_mode(mode: &LetterheadMode) -> LetterheadMode {
    match mode {
        LetterheadMode::ComputerGenerated => LetterheadMode::PrePrintedReserve,
        LetterheadMode::PrePrintedReserve => LetterheadMode::PlainBond,
        LetterheadMode::PlainBond => LetterheadMode::ComputerGenerated,
    }
}

/// Most severe diagnostic per block (with its fix, if any), for inline badges.
fn block_diagnostic(block: Block, diags: &[Diagnostic]) -> Option<&Diagnostic> {
    let rank = |s: Severity| match s {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Info => 2,
    };
    diags
        .iter()
        .filter(|d| block.matches_target(&d.target))
        .min_by_key(|d| (rank(d.severity), d.fix.is_none()))
}

// ---------------------------------------------------------------------------
// GPUI view
// ---------------------------------------------------------------------------

const SHEET_GAP_PX: f32 = 28.0;
const CANVAS_PAD_Y_PX: f32 = 28.0;
const CTRL_PX: f32 = 18.0;
const MAX_STRUCTURAL_HISTORY: usize = 100;

/// Block to activate on the next render, with an optional caret target and select-all flag.
type PendingFocus = (Block, Option<(InputRef, usize)>, bool);
type ParagraphInput = (Uuid, Entity<TextInput>, [Subscription; 2]);
type OutlineOp = fn(&mut MfrDocument, usize, usize) -> Option<FocusTarget>;

/// Snapshot of everything the canvas needs from the workspace for one frame.
struct Frame {
    doc: MfrDocument,
    rendered: RenderedDocument,
    diags: Vec<Diagnostic>,
    theme: Theme,
    s: f32,
    guides: bool,
    highlight: Option<DiagnosticTarget>,
    zoomed: bool,
}

/// The active block's overlay placement (pixels unless noted).
struct ActivePlacement {
    block: Block,
    page: usize,
    top_pt: f32,
    bottom_pt: f32,
    rows: Vec<OverlayRow>,
    shift_px: f32,
}

pub struct DocumentCanvas {
    workspace: WeakEntity<WorkspaceView>,
    fields: Vec<(Field, Entity<TextInput>)>,
    paragraphs: Vec<ParagraphInput>,
    active: Option<Block>,
    /// The active block's inputs have held focus at least once (losing it then deactivates).
    had_focus: bool,
    /// Last on-paper position of the active block (keeps the editor anchored while its
    /// content is momentarily empty and produces no ink).
    last_geom: Option<BlockGeom>,
    pending_focus: Option<PendingFocus>,
    undo_stack: Vec<Vec<mfr_core::Paragraph>>,
    redo_stack: Vec<Vec<mfr_core::Paragraph>>,
    /// Window-space origin of each sheet frame from the last paint (click → paper points).
    sheet_origins: Rc<RefCell<Vec<Point<Pixels>>>>,
    _subscriptions: Vec<Subscription>,
}

impl DocumentCanvas {
    pub fn new(workspace: WeakEntity<WorkspaceView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut fields = Vec::with_capacity(Field::ALL.len());
        let mut subs = Vec::with_capacity(Field::ALL.len() * 2);
        for field in Field::ALL {
            let input = cx.new(|cx| {
                TextInput::new("", cx)
                    .placeholder(field.placeholder())
                    .multiline(field.multiline())
                    .capture_tab(true)
            });
            subs.push(cx.subscribe_in(&input, window, move |this, input, ev, window, cx| {
                this.on_field_event(field, input, *ev, window, cx);
            }));
            subs.push(cx.observe(&input, |_, _, cx| cx.notify()));
            fields.push((field, input));
        }
        Self {
            workspace,
            fields,
            paragraphs: Vec::new(),
            active: None,
            had_focus: false,
            last_geom: None,
            pending_focus: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            sheet_origins: Rc::default(),
            _subscriptions: subs,
        }
    }

    /// Block currently being edited inline, if any.
    pub fn active_block(&self) -> Option<Block> {
        self.active
    }

    fn field_input(&self, field: Field) -> &Entity<TextInput> {
        &self
            .fields
            .iter()
            .find(|(f, _)| *f == field)
            .expect("every Field has an input")
            .1
    }

    fn input_entity(&self, input: InputRef) -> Option<Entity<TextInput>> {
        match input {
            InputRef::Field(f) => Some(self.field_input(f).clone()),
            InputRef::Paragraph(id) => self
                .paragraphs
                .iter()
                .find(|(pid, _, _)| *pid == id)
                .map(|(_, e, _)| e.clone()),
        }
    }

    fn document(&self, cx: &App) -> Option<MfrDocument> {
        self.workspace.upgrade().map(|ws| ws.read(cx).document.clone())
    }

    /// Mutates the workspace document, then recomputes layout + lint (autosave follows).
    fn update_workspace<R>(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut WorkspaceView) -> R) -> Option<R> {
        self.workspace
            .update(cx, |ws, cx| {
                let r = f(ws);
                ws.document.updated_at = chrono::Utc::now();
                ws.recompute();
                cx.notify();
                r
            })
            .ok()
    }

    fn update_doc<R>(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut MfrDocument) -> R) -> Option<R> {
        self.update_workspace(cx, |ws| f(&mut ws.document))
    }

    /// Pushes document values into every field input after a change that did not come from
    /// typing (fixes, toggles, people picker).
    fn force_sync_fields(&self, cx: &mut Context<Self>) {
        let Some(doc) = self.document(cx) else { return };
        for (field, input) in &self.fields {
            let text = field.read(&doc);
            input.update(cx, |i, cx| i.set_text(text, cx));
        }
    }

    // ----- activation & focus -----

    /// Queues focus for a block (from the palette, diagnostics drawer, toolbar, or tests).
    pub fn request_focus(&mut self, block: Block, cx: &mut Context<Self>) {
        self.pending_focus = Some((block, None, false));
        cx.notify();
    }

    pub fn deactivate(&mut self, cx: &mut Context<Self>) {
        if self.active.take().is_some() {
            cx.notify();
        }
        self.had_focus = false;
    }

    fn activate(
        &mut self,
        block: Block,
        target: Option<(InputRef, usize)>,
        select_all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.document(cx) else { return };
        if self.active != Some(block) {
            self.last_geom = None;
        }
        self.active = Some(block);
        self.had_focus = false;
        if let Block::Paragraph(_) = block {
            self.sync_paragraphs(&doc, false, window, cx);
        }
        let (input, offset) = target.unwrap_or_else(|| {
            let first = block.inputs()[0];
            (first, input_text(first, &doc).len())
        });
        if let Some(entity) = self.input_entity(input) {
            if let InputRef::Field(f) = input {
                let text = f.read(&doc);
                entity.update(cx, |i, cx| i.set_text(text, cx));
            }
            window.focus(&entity.read(cx).focus_handle(cx), cx);
            entity.update(cx, |i, cx| {
                if select_all {
                    i.select_all_text(cx);
                } else {
                    i.set_cursor(offset, cx);
                }
            });
        }
        cx.notify();
    }

    fn deactivate_and_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deactivate(cx);
        if let Some(ws) = self.workspace.upgrade() {
            let handle = ws.read(cx).focus_handle.clone();
            window.focus(&handle, cx);
        }
    }

    fn any_input_focused(&self, block: Block, window: &Window, cx: &App) -> bool {
        block.inputs().into_iter().any(|i| {
            self.input_entity(i)
                .is_some_and(|e| e.read(cx).focus_handle(cx).is_focused(window))
        })
    }

    /// Moves to the next / previous input in reading order (crossing block boundaries).
    fn step_focus(&mut self, from: InputRef, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.document(cx) else { return };
        let order = input_order(&doc);
        let Some(pos) = order.iter().position(|(_, i)| *i == from) else { return };
        let next = if forward { order.get(pos + 1) } else { pos.checked_sub(1).and_then(|p| order.get(p)) };
        if let Some(&(block, input)) = next {
            let offset = if forward { 0 } else { input_text(input, &doc).len() };
            self.activate(block, Some((input, offset)), false, window, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn activate_at(
        &mut self,
        block: Block,
        page: usize,
        position: Point<Pixels>,
        s: f32,
        shift_px: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspace.upgrade() else { return };
        let (doc, rendered) = {
            let ws = ws.read(cx);
            (ws.document.clone(), ws.rendered.clone())
        };
        let target = self.sheet_origins.borrow().get(page).copied().and_then(|origin| {
            let x_pt = (f32::from(position.x - origin.x) - GUTTER_PX) / s;
            let y_pt = (f32::from(position.y - origin.y) - shift_px) / s;
            let map = element_blocks(&rendered, &doc);
            let pg = rendered.pages.get(page)?;
            let els: Vec<&RenderedElement> = pg
                .elements
                .iter()
                .zip(&map[page])
                .filter(|(_, b)| **b == Some(block))
                .map(|(e, _)| e)
                .collect();
            click_target(block, &doc, &els, x_pt, y_pt)
        });
        self.activate(block, target, false, window, cx);
    }

    /// Click on blank paper (between, beside, or below printed blocks): starts editing the
    /// block a word processor would put the caret in. `reflow` is the active editor's
    /// `(bottom_pt, shift_px)` on this page, so clicks below a live, taller editor map back
    /// to laid-out coordinates. Clicks in the grey gutters end inline editing instead.
    #[allow(clippy::too_many_arguments)]
    fn click_paper(
        &mut self,
        page: usize,
        position: Point<Pixels>,
        s: f32,
        reflow: Option<(f32, f32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = self.sheet_origins.borrow().get(page).copied() else { return };
        let x_pt = (f32::from(position.x - origin.x) - GUTTER_PX) / s;
        if !(0.0..=LETTER_WIDTH_PT).contains(&x_pt) {
            self.deactivate_and_blur(window, cx);
            return;
        }
        let mut y_px = f32::from(position.y - origin.y);
        if let Some((bottom_pt, shift_px)) = reflow
            && y_px >= bottom_pt * s + shift_px
        {
            y_px -= shift_px;
        }
        let y_pt = y_px / s;
        let Some(ws) = self.workspace.upgrade() else { return };
        let (doc, rendered) = {
            let ws = ws.read(cx);
            (ws.document.clone(), ws.rendered.clone())
        };
        let map = element_blocks(&rendered, &doc);
        let geoms = block_geoms(&rendered, &map, &doc);
        let Some((block, at_end)) = blank_click_block(&geoms, page, y_pt, &doc) else { return };
        let target = if at_end {
            block.inputs().last().map(|&i| (i, input_text(i, &doc).len()))
        } else {
            let els: Vec<&RenderedElement> = rendered
                .pages
                .get(page)
                .map(|pg| {
                    pg.elements
                        .iter()
                        .zip(&map[page])
                        .filter(|(_, b)| **b == Some(block))
                        .map(|(e, _)| e)
                        .collect()
                })
                .unwrap_or_default();
            click_target(block, &doc, &els, x_pt, y_pt)
        };
        self.activate(block, target, false, window, cx);
    }

    // ----- input events -----

    fn on_field_event(
        &mut self,
        field: Field,
        input: &Entity<TextInput>,
        ev: TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            TextInputEvent::Changed => {
                let text = input.read(cx).text().to_string();
                if field == Field::Date && text.trim().eq_ignore_ascii_case("today") {
                    let today = Local::now().date_naive();
                    if let Some(formatted) = self.update_doc(cx, |d| {
                        d.date = today;
                        d.formatted_date()
                    }) {
                        let len = formatted.len();
                        input.update(cx, |i, cx| {
                            i.set_text(formatted, cx);
                            i.set_cursor(len, cx);
                        });
                    }
                } else {
                    self.update_doc(cx, |d| field.write(d, &text));
                }
            }
            // Word-style: Enter in SUBJECT: drops straight into the body (paragraph 1).
            TextInputEvent::Enter if field == Field::Subject => self.focus_body_start(window, cx),
            TextInputEvent::Enter | TextInputEvent::Tab => {
                self.step_focus(InputRef::Field(field), true, window, cx);
            }
            TextInputEvent::ShiftTab => self.step_focus(InputRef::Field(field), false, window, cx),
            // The input only emits these on its first / last visual row, so multi-line lists
            // (MEMORANDUM FOR, references, attachments, ...) flow on to their neighbours too.
            TextInputEvent::NavigateDown => {
                self.step_focus(InputRef::Field(field), true, window, cx);
            }
            TextInputEvent::NavigateUp => {
                self.step_focus(InputRef::Field(field), false, window, cx);
            }
            TextInputEvent::MoveUp | TextInputEvent::MoveDown if is_reorderable_list(field) => {
                self.move_item(field, ev == TextInputEvent::MoveUp, window, cx);
            }
            _ => {}
        }
    }

    /// Puts the caret at the start of paragraph 1 (creating it when the body is empty).
    fn focus_body_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.document(cx) else { return };
        if doc.paragraphs.is_empty() {
            self.structural(window, cx, |d| {
                d.paragraphs.push(mfr_core::Paragraph::new(0, ""));
                Some(FocusTarget { index: 0, offset: 0 })
            });
        } else {
            self.focus_paragraph(FocusTarget { index: 0, offset: 0 }, window, cx);
        }
    }

    /// Reorders the list item under the caret of a list field.
    fn move_item(&mut self, field: Field, up: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.field_input(field).clone();
        let (text, cursor) = {
            let i = input.read(cx);
            (i.text().to_string(), i.cursor())
        };
        let idx = item_index_at(&text, cursor);
        let column = cursor - item_start(&text, idx).min(cursor);
        let Some(new_idx) = self.update_doc(cx, |d| move_list_item(d, field, idx, up)).flatten() else {
            return;
        };
        let Some(doc) = self.document(cx) else { return };
        let new_text = field.read(&doc);
        let start = item_start(&new_text, new_idx);
        let line_len = new_text[start..].split('\n').next().map_or(0, str::len);
        input.update(cx, |i, cx| {
            i.set_text(new_text, cx);
            i.set_cursor(start + column.min(line_len), cx);
        });
        window.focus(&input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn sync_paragraphs(&mut self, doc: &MfrDocument, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut old = std::mem::take(&mut self.paragraphs);
        let mut next = Vec::with_capacity(doc.paragraphs.len());
        for p in &doc.paragraphs {
            let entry = match old.iter().position(|(id, _, _)| *id == p.id) {
                Some(pos) => old.swap_remove(pos),
                None => {
                    let id = p.id;
                    let text = p.text.clone();
                    let input = cx.new(|cx| {
                        TextInput::new(text, cx)
                            .capture_tab(true)
                            .placeholder("Type paragraph text\u{2026}")
                    });
                    let sub = cx.subscribe_in(&input, window, move |this, input, ev, window, cx| {
                        this.on_paragraph_event(id, input, *ev, window, cx);
                    });
                    let obs = cx.observe(&input, |_, _, cx| cx.notify());
                    (id, input, [sub, obs])
                }
            };
            let focused = entry.1.read(cx).focus_handle(cx).is_focused(window);
            if force || !focused {
                let text = p.text.clone();
                entry.1.update(cx, |i, cx| i.set_text(text, cx));
            }
            next.push(entry);
        }
        self.paragraphs = next;
    }

    fn focus_paragraph(&mut self, target: FocusTarget, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.document(cx) else { return };
        if let Some(p) = doc.paragraphs.get(target.index) {
            let id = p.id;
            self.activate(
                Block::Paragraph(id),
                Some((InputRef::Paragraph(id), target.offset)),
                false,
                window,
                cx,
            );
        }
    }

    /// Applies an outline op with structural undo history, re-syncs inputs, and moves focus.
    fn structural(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        op: impl FnOnce(&mut MfrDocument) -> Option<FocusTarget>,
    ) {
        let Some(before) = self.document(cx).map(|d| d.paragraphs) else { return };
        let Some(target) = self.update_doc(cx, op).flatten() else { return };
        self.undo_stack.push(before);
        if self.undo_stack.len() > MAX_STRUCTURAL_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.resync_and_focus(target, window, cx);
    }

    fn resync_and_focus(&mut self, target: FocusTarget, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.document(cx) {
            self.sync_paragraphs(&doc, true, window, cx);
        }
        self.focus_paragraph(target, window, cx);
        cx.notify();
    }

    fn restore(&mut self, redo: bool, focus_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let popped = if redo { self.redo_stack.pop() } else { self.undo_stack.pop() };
        let Some(snapshot) = popped else { return };
        let len = snapshot.len();
        let Some(current) = self.update_doc(cx, |d| std::mem::replace(&mut d.paragraphs, snapshot)) else {
            return;
        };
        if redo {
            self.undo_stack.push(current);
        } else {
            self.redo_stack.push(current);
        }
        let index = focus_index.min(len.saturating_sub(1));
        let offset = self
            .document(cx)
            .and_then(|d| d.paragraphs.get(index).map(|p| p.text.len()))
            .unwrap_or(0);
        self.resync_and_focus(FocusTarget { index, offset }, window, cx);
    }

    fn on_paragraph_event(
        &mut self,
        id: Uuid,
        input: &Entity<TextInput>,
        ev: TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.document(cx) else { return };
        let Some(idx) = doc.paragraphs.iter().position(|p| p.id == id) else { return };
        let cursor = input.read(cx).cursor();
        let op: Option<OutlineOp> = match ev {
            TextInputEvent::Changed => {
                let text = input.read(cx).text().to_string();
                self.update_doc(cx, |d| {
                    if let Some(p) = d.paragraphs.get_mut(idx) {
                        p.text = text;
                    }
                });
                None
            }
            TextInputEvent::Enter => Some(editor::enter_paragraph),
            TextInputEvent::Tab => Some(editor::indent),
            TextInputEvent::ShiftTab => Some(editor::outdent),
            TextInputEvent::MoveUp => Some(editor::move_up),
            TextInputEvent::MoveDown => Some(editor::move_down),
            TextInputEvent::BackspaceAtStart => {
                if idx == 0 && doc.paragraphs[0].depth == 0 {
                    self.step_focus(InputRef::Paragraph(id), false, window, cx);
                } else {
                    self.structural(window, cx, |d| editor::backspace_paragraph(d, idx));
                }
                None
            }
            TextInputEvent::DeleteAtEnd => {
                self.structural(window, cx, |d| editor::delete_at_end(d, idx));
                None
            }
            TextInputEvent::NavigateUp => {
                self.step_focus(InputRef::Paragraph(id), false, window, cx);
                None
            }
            TextInputEvent::NavigateDown => {
                self.step_focus(InputRef::Paragraph(id), true, window, cx);
                None
            }
            TextInputEvent::UndoUnhandled => {
                self.restore(false, idx, window, cx);
                None
            }
            TextInputEvent::RedoUnhandled => {
                self.restore(true, idx, window, cx);
                None
            }
        };
        if let Some(op) = op {
            self.structural(window, cx, |d| op(d, idx, cursor));
        }
    }

    // ----- commands (toolbar + gutter) -----

    fn active_paragraph_index(&self, doc: &MfrDocument) -> Option<usize> {
        match self.active {
            Some(Block::Paragraph(id)) => doc.paragraphs.iter().position(|p| p.id == id),
            _ => None,
        }
    }

    /// `+ Paragraph` / `+ Subparagraph`: inserts after the active paragraph (or at the end),
    /// at the same depth or one level deeper (clamped to `prev.depth + 1`).
    pub fn add_paragraph(&mut self, sub: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.document(cx) else { return };
        let after = self
            .active_paragraph_index(&doc)
            .unwrap_or(doc.paragraphs.len().saturating_sub(1));
        let depth = doc.paragraphs.get(after).map_or(0, |p| p.depth) + u8::from(sub);
        self.structural(window, cx, move |d| {
            let index = d.insert_paragraph_after(after, depth, "");
            Some(FocusTarget { index, offset: 0 })
        });
    }

    fn paragraph_op(&mut self, id: Uuid, op: OutlineOp, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.document(cx) else { return };
        let Some(idx) = doc.paragraphs.iter().position(|p| p.id == id) else { return };
        let offset = self
            .input_entity(InputRef::Paragraph(id))
            .map_or(doc.paragraphs[idx].text.len(), |e| e.read(cx).cursor());
        self.structural(window, cx, |d| op(d, idx, offset));
    }

    fn remove_block(&mut self, block: Block, window: &mut Window, cx: &mut Context<Self>) {
        if let Block::Paragraph(id) = block {
            let Some(doc) = self.document(cx) else { return };
            let Some(idx) = doc.paragraphs.iter().position(|p| p.id == id) else { return };
            self.structural(window, cx, |d| {
                d.delete_paragraph(idx).then(|| FocusTarget {
                    index: idx.saturating_sub(1),
                    offset: d.paragraphs[idx.saturating_sub(1)].text.len(),
                })
            });
            return;
        }
        self.update_doc(cx, |d| block.remove(d));
        self.force_sync_fields(cx);
        self.deactivate_and_blur(window, cx);
    }

    /// Adds an optional block with starter content and starts editing it.
    pub fn insert_block(&mut self, block: Block, window: &mut Window, cx: &mut Context<Self>) {
        let Some(placeholder) = self.update_workspace(cx, |ws| {
            let author = ws.default_author().cloned();
            block.insert(&mut ws.document, author.as_ref())
        }) else {
            return;
        };
        self.force_sync_fields(cx);
        self.activate(block, None, placeholder, window, cx);
    }

    /// Toolbar `Signature`: adds the default author's block, or opens the people picker.
    pub fn signature_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_sig = self.document(cx).is_some_and(|d| d.signature.is_some());
        if has_sig {
            self.pick_person(InsertTarget::Signature, window, cx);
        } else {
            self.insert_block(Block::Signature, window, cx);
        }
    }

    fn pick_person(&mut self, target: InsertTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.deactivate(cx);
        let _ = self
            .workspace
            .update(cx, |ws, cx| ws.open_people_modal(target, window, cx));
    }

    fn apply_lint_fix(&mut self, diag: &Diagnostic, cx: &mut Context<Self>) {
        match diag.fix.clone() {
            Some(fix) => {
                self.update_doc(cx, |d| apply_fix(d, &fix));
                self.force_sync_fields(cx);
            }
            None => {
                let target = diag.target.clone();
                let _ = self.workspace.update(cx, |ws, cx| {
                    ws.show_diagnostics = true;
                    ws.highlighted_target = Some(target);
                    cx.notify();
                });
            }
        }
    }

    // ----- rendering -----

    fn frame(&self, cx: &App) -> Option<Frame> {
        let ws = self.workspace.upgrade()?;
        let ws = ws.read(cx);
        let canvas_w = ws.canvas_width();
        Some(Frame {
            doc: ws.document.clone(),
            rendered: ws.rendered.clone(),
            diags: ws.diagnostics.clone(),
            theme: ws.theme,
            s: ws.preview.px_per_pt(canvas_w),
            guides: ws.preview.show_guides,
            highlight: ws.highlighted_target.clone(),
            zoomed: ws.preview.zoom != preview::Zoom::Fit,
        })
    }

    fn sync_inputs(&mut self, f: &Frame, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_paragraphs(&f.doc, false, window, cx);
        let colors = InputColors::paper(f.theme.accent);
        for (field, input) in &self.fields {
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            let text = (!focused).then(|| field.read(&f.doc));
            input.update(cx, |i, cx| {
                i.set_colors(colors, cx);
                if let Some(text) = text {
                    i.set_text(text, cx);
                }
            });
        }
        for (_, input, _) in &self.paragraphs {
            input.update(cx, |i, cx| i.set_colors(colors, cx));
        }
    }

    fn placement(&mut self, f: &Frame, geoms: &[BlockGeom], map: &[Vec<Option<Block>>], cx: &App) -> Option<ActivePlacement> {
        let block = self.active?;
        let geom = geoms.iter().find(|g| g.block == block).copied().or(self.last_geom)?;
        self.last_geom = Some(geom);
        let page = f.rendered.pages.get(geom.page)?;
        let els: Vec<&RenderedElement> = page
            .elements
            .iter()
            .zip(&map[geom.page])
            .filter(|(_, b)| **b == Some(block))
            .map(|(e, _)| e)
            .collect();
        let m = f.rendered.metrics.margins;
        let size = f.rendered.metrics.font_size_pt;
        let rows = overlay_rows(block, &f.doc, &els, m.left_pt, LETTER_WIDTH_PT - m.right_pt, size);
        let top_pt = els
            .iter()
            .filter(|e| e.kind != ElementKind::SignedStamp)
            .map(|e| e.y_pt)
            .reduce(f32::min)
            .unwrap_or(geom.y0);

        // Reflow: push everything below down by however much taller the live editor is.
        let lh_px = f.rendered.line_height_pt * f.s;
        let overlay_px: f32 = rows
            .iter()
            .map(|r| {
                let h = r
                    .input
                    .and_then(|i| self.input_entity(i))
                    .and_then(|e| e.read(cx).content_height())
                    .map_or(lh_px, f32::from);
                h.max(lh_px)
            })
            .sum();
        let printed_px = (geom.y1 - top_pt).max(0.0) * f.s;
        let shift_px = if block == Block::Letterhead {
            0.0
        } else if geoms.iter().any(|g| g.block == block) {
            (overlay_px - printed_px).max(0.0)
        } else {
            overlay_px
        };
        Some(ActivePlacement {
            block,
            page: geom.page,
            top_pt,
            bottom_pt: geom.y1,
            rows,
            shift_px,
        })
    }

    fn render_sheet(
        &self,
        f: &Frame,
        page_idx: usize,
        map: &[Option<Block>],
        geoms: &[(usize, BlockGeom)],
        placement: Option<&ActivePlacement>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = f.theme;
        let s = f.s;
        let page = &f.rendered.pages[page_idx];
        let paper_w = page.width_pt.max(LETTER_WIDTH_PT) * s;
        let paper_h = page.height_pt.max(LETTER_HEIGHT_PT) * s;
        let frame_w = paper_w + 2.0 * GUTTER_PX;
        let lh_px = f.rendered.line_height_pt * s;
        let active = placement.map(|p| p.block);
        let shift_for = |y_pt: f32| -> f32 {
            match placement {
                Some(p) if p.page == page_idx && y_pt >= p.bottom_pt - 0.01 => p.shift_px,
                _ => 0.0,
            }
        };
        let diag_color = |sev: Severity| match sev {
            Severity::Error => t.error,
            Severity::Warning => t.warning,
            Severity::Info => t.accent,
        };

        let origins = self.sheet_origins.clone();
        let origin_probe = canvas(
            move |bounds, _, _| {
                let mut o = origins.borrow_mut();
                if o.len() <= page_idx {
                    o.resize(page_idx + 1, point(px(0.), px(0.)));
                }
                o[page_idx] = bounds.origin;
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        // --- the sheet itself: printed elements only (spotless) ---
        let mut paper = div()
            .absolute()
            .left(px(GUTTER_PX))
            .top_0()
            .w(px(paper_w))
            .h(px(paper_h))
            .bg(t.paper_bg)
            .text_color(t.paper_ink)
            .shadow(vec![
                BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, if t.is_dark { 0.5 } else { 0.10 }),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, if t.is_dark { 0.4 } else { 0.09 }),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(32.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]);
        if let Some(seal) = page.seal {
            // Real DAF seal (or the user's uploaded unit seal), aspect-fit inside the seal rect.
            paper = paper.child(
                div()
                    .id("letterhead-seal")
                    .absolute()
                    .left(px(seal.x_pt * s))
                    .top(px(seal.y_pt * s))
                    .w(px(seal.width_pt * s))
                    .h(px(seal.height_pt * s))
                    .child(
                        img(crate::seal::seal_image(f.doc.letterhead.custom_seal_path.as_deref()))
                            .size_full(),
                    ),
            );
        }
        if let Some(rect) = page.unit_seal
            && let Some(image) = crate::seal::load_cached(f.doc.letterhead.unit_seal_path.as_deref())
        {
            // Optional unit seal at the upper right (skipped when the file is gone).
            paper = paper.child(
                div()
                    .id("letterhead-unit-seal")
                    .absolute()
                    .left(px(rect.x_pt * s))
                    .top(px(rect.y_pt * s))
                    .w(px(rect.width_pt * s))
                    .h(px(rect.height_pt * s))
                    .child(img(image).size_full()),
            );
        }
        for (el, block) in page.elements.iter().zip(map) {
            if block.is_some() && *block == active {
                continue;
            }
            let underline = block
                .and_then(|b| block_diagnostic(b, &f.diags))
                .filter(|d| d.severity != Severity::Info)
                .map(|d| diag_color(d.severity));
            paper = paper.child(printed_element(el, s, shift_for(el.y_pt), t.paper_ink, underline));
        }
        // Faint in-place prompts for empty SUBJECT: / paragraphs so blank spots read as
        // "click and type here" (canvas only; never exported).
        let margins = f.rendered.metrics.margins;
        let size = f.rendered.metrics.font_size_pt;
        for &(_, g) in geoms.iter().filter(|(_, g)| g.page == page_idx) {
            if Some(g.block) == active {
                continue;
            }
            let (x_pt, text) = match g.block {
                Block::Subject if f.doc.subject.trim().is_empty() => {
                    (margins.left_pt + text_width_pt("SUBJECT:  ", size), "Title Case Subject")
                }
                Block::Paragraph(id)
                    if f.doc.paragraphs.iter().any(|p| p.id == id && p.text.trim().is_empty()) =>
                {
                    let label = page
                        .elements
                        .iter()
                        .zip(map)
                        .find(|(e, b)| **b == Some(g.block) && e.kind == ElementKind::ParagraphLabel)
                        .map(|(e, _)| e.x_pt + e.width_pt + text_width_pt("  ", size));
                    (label.unwrap_or(g.x0), "Type paragraph text\u{2026}")
                }
                _ => continue,
            };
            paper = paper.child(
                div()
                    .absolute()
                    .left(px(x_pt * s))
                    .top(px(g.y0 * s + shift_for(g.y0)))
                    .h(px(lh_px))
                    .font_family("Times New Roman")
                    .text_size(px(size * s))
                    .line_height(px(lh_px))
                    .italic()
                    .whitespace_nowrap()
                    .text_color(t.paper_ink.opacity(0.32))
                    .child(text),
            );
        }
        if f.guides {
            paper = paper.children(preview::render_guides(&t, &f.rendered, page, s));
        }

        let sheet_group: SharedString = format!("sheet-{page_idx}").into();
        let reflow = placement
            .filter(|p| p.page == page_idx)
            .map(|p| (p.bottom_pt, p.shift_px));
        let mut frame = div()
            .id(("sheet", page_idx))
            .group(sheet_group.clone())
            .relative()
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.click_paper(page_idx, ev.position, s, reflow, window, cx);
                }),
            )
            .flex_none()
            .w(px(frame_w))
            .h(px(paper_h + placement.filter(|p| p.page == page_idx).map_or(0.0, |p| p.shift_px)))
            .child(origin_probe)
            .child(paper);

        // --- hover / click targets with gutter micro-controls ---
        for &(gi, g) in geoms.iter().filter(|(_, g)| g.page == page_idx) {
            if Some(g.block) == active {
                continue;
            }
            let shift = shift_for(g.y0);
            let pad = 2.0;
            let group: SharedString = format!("blk-{gi}").into();
            let flagged = f.highlight.as_ref().is_some_and(|h| g.block.matches_target(h));
            let block = g.block;
            let mut hit = div()
                .id(("blk", gi))
                .group(group.clone())
                .absolute()
                .left_0()
                .top(px(g.y0 * s + shift - pad))
                .w(px(frame_w))
                .h(px(((g.y1 - g.y0) * s).max(lh_px) + 2.0 * pad))
                .cursor_text()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.activate_at(block, page_idx, ev.position, s, shift, window, cx);
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(GUTTER_PX + g.x0 * s - 5.0))
                        .top_0()
                        .w(px((g.x1 - g.x0) * s + 10.0))
                        .h_full()
                        .rounded(px(3.0))
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .when(flagged, |el| el.bg(t.warning.opacity(0.14)))
                        .group_hover(group.clone(), |st| {
                            st.bg(t.accent.opacity(0.06)).border_color(t.accent.opacity(0.32))
                        }),
                );
            if let Some(controls) = self.gutter_controls(block, &f.doc, false, t, cx) {
                hit = hit.child(
                    controls
                        .absolute()
                        .top(px(pad))
                        .left(px(GUTTER_PX - 8.0 - CTRL_PX * 3.0 - 4.0))
                        .opacity(0.0)
                        .group_hover(group, |st| st.opacity(1.0)),
                );
            }
            frame = frame.child(hit);
        }

        // --- inline "+ Add ..." ghost prompts in natural AFH 33-337 positions ---
        for (block, x_pt, y_pt) in ghost_prompts(f, page_idx, geoms) {
            let shift = shift_for(y_pt);
            let label = match block {
                Block::References => "+ Add Reference",
                Block::Signature => "+ Add Signature Block",
                Block::Attachments => "+ Add Attachment",
                Block::CourtesyCopies => "+ Add cc:",
                b => b.label(),
            };
            let gh = lh_px.min(18.0);
            frame = frame.child(
                div()
                    .id(SharedString::from(format!("ghost-{block:?}-{page_idx}")))
                    .absolute()
                    .left(px(GUTTER_PX + x_pt * s - 4.0))
                    .top(px(y_pt * s + shift + (lh_px - gh) / 2.0))
                    .h(px(gh))
                    .px(px(4.0))
                    .flex()
                    .items_center()
                    .rounded(px(3.0))
                    .text_size(px((9.5 * s).clamp(10.0, 13.0)))
                    .whitespace_nowrap()
                    .text_color(t.accent.opacity(0.45))
                    .cursor_pointer()
                    .hover(move |st| st.bg(t.accent.opacity(0.08)).text_color(t.accent))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| this.insert_block(block, window, cx)))
                    .child(label),
            );
        }

        // --- inline lint badges in the right gutter (first occurrence of each block) ---
        for &(_, g) in geoms.iter().filter(|(_, g)| g.page == page_idx) {
            if geoms.iter().any(|(_, o)| o.block == g.block && o.page < g.page) {
                continue;
            }
            let Some(d) = block_diagnostic(g.block, &f.diags).cloned() else { continue };
            let color = diag_color(d.severity);
            let top = if Some(g.block) == active {
                placement.map_or(g.y0, |p| p.top_pt) * s
            } else {
                g.y0 * s + shift_for(g.y0)
            };
            frame = frame.child(self.lint_badge(g.block, d, color, frame_w, top, t, cx));
        }

        // --- active inline editor ---
        if let Some(p) = placement.filter(|p| p.page == page_idx) {
            frame = frame.child(self.render_overlay(f, p, frame_w, cx));
        }

        frame
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .into_any_element()
    }

    fn render_overlay(&self, f: &Frame, p: &ActivePlacement, frame_w: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = f.theme;
        let s = f.s;
        let size = f.rendered.metrics.font_size_pt;
        let lh_px = f.rendered.line_height_pt * s;
        let x0 = p
            .rows
            .iter()
            .map(|r| r.label.as_ref().map_or(r.input_x, |l| l.1.min(r.input_x)))
            .reduce(f32::min)
            .unwrap_or(0.0);
        let x1 = p.rows.iter().map(|r| r.right).reduce(f32::max).unwrap_or(LETTER_WIDTH_PT);

        let rows = p.rows.iter().map(|r| {
            let (family, pt, bold) = match r.copperplate {
                Some(pt) => ("Copperplate Gothic Bold", pt, true),
                None => ("Times New Roman", size, false),
            };
            let row_lh = line_height_pt(pt) * s;
            let label_w = (r.input_x * s).max(0.0);
            let mut row = div()
                .flex()
                .w(px(frame_w))
                .pl(px(GUTTER_PX))
                .font_family(family)
                .text_size(px(pt * s))
                .line_height(px(row_lh))
                .text_color(t.paper_ink)
                .when(bold, |el| el.font_weight(FontWeight::BOLD))
                .child(
                    div()
                        .flex_none()
                        .w(px(label_w))
                        .h(px(row_lh))
                        .whitespace_nowrap()
                        .when_some(r.label.clone(), |el, (text, x, underline)| {
                            el.child(
                                div()
                                    .pl(px(x * s))
                                    .when(underline, |el| el.underline())
                                    .child(text),
                            )
                        }),
                );
            match r.input.and_then(|i| self.input_entity(i)) {
                Some(input) => {
                    row = row.child(
                        div()
                            .flex_none()
                            .w(px(((r.right - r.input_x) * s).max(40.0)))
                            .min_h(px(row_lh))
                            .cursor_text()
                            .child(input),
                    );
                }
                None if r.label.is_some() && r.input_x <= r.label.as_ref().map_or(0.0, |l| l.1) => {
                    // Heading-only row: label column already holds it; let it overflow freely.
                }
                None => {}
            }
            row
        });

        div()
            .id("active-block")
            .absolute()
            .left_0()
            .top(px(p.top_pt * s))
            .w(px(frame_w))
            .min_h(px(lh_px))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                // Soft focus ring around the live editor, drawn on the paper.
                div()
                    .absolute()
                    .left(px(GUTTER_PX + x0 * s - 6.0))
                    .w(px((x1 - x0) * s + 12.0))
                    .top(px(-3.0))
                    .bottom(px(-3.0))
                    .rounded(px(3.0))
                    .bg(t.paper_bg)
                    .border_1()
                    .border_color(t.accent.opacity(0.45)),
            )
            .child(div().relative().flex().flex_col().children(rows))
            .when_some(self.gutter_controls(p.block, &f.doc, true, t, cx), |el, controls| {
                el.child(
                    controls
                        .absolute()
                        .top_0()
                        .left(px(GUTTER_PX - 8.0 - CTRL_PX * 3.0 - 4.0)),
                )
            })
            .child(
                div()
                    .absolute()
                    .top(px(-18.0))
                    .left(px(GUTTER_PX + x0 * s - 6.0))
                    .text_size(px(10.0))
                    .text_color(t.accent)
                    .whitespace_nowrap()
                    .child(p.block.label()),
            )
    }

    /// Floating micro-controls for a block (left gutter). `active` adds caret-dependent
    /// controls such as list item reordering.
    fn gutter_controls(&self, block: Block, doc: &MfrDocument, active: bool, t: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let mut buttons: Vec<Stateful<Div>> = Vec::new();
        let btn = |id: &'static str, label: &'static str, on: bool| gutter_button(id, label, on, t);
        match block {
            Block::Paragraph(id) => {
                let op = |op: OutlineOp| {
                    cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                        this.paragraph_op(id, op, window, cx)
                    })
                };
                buttons.push(btn("p-up", "\u{2191}", false).on_click(op(editor::move_up)));
                buttons.push(btn("p-down", "\u{2193}", false).on_click(op(editor::move_down)));
                buttons.push(btn("p-add", "+", false).on_click(cx.listener(move |this, _, window, cx| {
                    let Some(doc) = this.document(cx) else { return };
                    let Some(idx) = doc.paragraphs.iter().position(|p| p.id == id) else { return };
                    let depth = doc.paragraphs[idx].depth;
                    this.structural(window, cx, move |d| {
                        let index = d.insert_paragraph_after(idx, depth, "");
                        Some(FocusTarget { index, offset: 0 })
                    });
                })));
                buttons.push(btn("p-out", "\u{2190}", false).on_click(op(editor::outdent)));
                buttons.push(btn("p-in", "\u{2192}", false).on_click(op(editor::indent)));
                if block.removable(doc) {
                    buttons.push(btn("p-del", "\u{00d7}", false).on_click(
                        cx.listener(move |this, _, window, cx| this.remove_block(block, window, cx)),
                    ));
                }
                return Some(grid(buttons));
            }
            Block::Date => {
                buttons.push(gutter_button("date-fmt", "Fmt", false, t).w_auto().on_click(cx.listener(
                    |this, _, _, cx| {
                        this.update_doc(cx, |d| d.date_format = next_date_format(d.date_format));
                        this.force_sync_fields(cx);
                    },
                )));
            }
            Block::Letterhead => {
                buttons.push(gutter_button("lh-seal", "Seal", doc.letterhead.show_seal, t).w_auto().on_click(
                    cx.listener(|this, _, _, cx| {
                        this.update_doc(cx, |d| d.letterhead.show_seal = !d.letterhead.show_seal);
                    }),
                ));
            }
            Block::Signature | Block::JuniorSignature => {
                let primary = block == Block::Signature;
                let stamped = if primary { &doc.signature } else { &doc.dual_signature_left }
                    .as_ref()
                    .is_some_and(|s| s.electronic_signed_stamp);
                let target = if primary { InsertTarget::Signature } else { InsertTarget::DualSignature };
                buttons.push(gutter_button("sig-pick", "Person", false, t).w_auto().on_click(cx.listener(
                    move |this, _, window, cx| this.pick_person(target, window, cx),
                )));
                buttons.push(gutter_button("sig-stamp", "//S//", stamped, t).w_auto().on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.update_doc(cx, |d| {
                            let sig = if primary { &mut d.signature } else { &mut d.dual_signature_left };
                            if let Some(s) = sig {
                                s.electronic_signed_stamp = !s.electronic_signed_stamp;
                            }
                        });
                    },
                )));
                if primary {
                    let dual = doc.dual_signature_left.is_some();
                    buttons.push(gutter_button("sig-dual", "Dual", dual, t).w_auto().on_click(cx.listener(
                        move |this, _, window, cx| {
                            if dual {
                                this.update_doc(cx, |d| d.dual_signature_left = None);
                            } else {
                                this.insert_block(Block::JuniorSignature, window, cx);
                            }
                        },
                    )));
                }
            }
            _ => {}
        }
        if active
            && let Some(&field) = block.fields().first()
            && is_reorderable_list(field)
        {
            buttons.push(btn("item-up", "\u{2191}", false).on_click(
                cx.listener(move |this, _, window, cx| this.move_item(field, true, window, cx)),
            ));
            buttons.push(btn("item-down", "\u{2193}", false).on_click(
                cx.listener(move |this, _, window, cx| this.move_item(field, false, window, cx)),
            ));
        }
        if block.removable(doc) {
            buttons.push(btn("blk-del", "\u{00d7}", false).on_click(
                cx.listener(move |this, _, window, cx| this.remove_block(block, window, cx)),
            ));
        }
        (!buttons.is_empty()).then(|| {
            div()
                .w(px(CTRL_PX * 3.0 + 4.0))
                .flex()
                .flex_col()
                .items_end()
                .gap(px(2.0))
                .children(buttons)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn lint_badge(
        &self,
        block: Block,
        d: Diagnostic,
        color: Hsla,
        frame_w: f32,
        top: f32,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let group: SharedString = format!("lint-{block:?}").into();
        let has_fix = d.fix.is_some();
        let message = format!("{}  \u{00b7}  {}", d.message, d.reference);
        div()
            .id(SharedString::from(format!("lint-{block:?}")))
            .group(group.clone())
            .absolute()
            .top(px(top))
            .left(px(frame_w - GUTTER_PX + 8.0))
            .h(px(CTRL_PX))
            .px(px(6.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .rounded_full()
            .border_1()
            .border_color(color.opacity(0.5))
            .bg(color.opacity(0.12))
            .text_size(px(10.0))
            .text_color(color)
            .cursor_pointer()
            .hover(move |st| st.bg(color.opacity(0.24)))
            .child(div().flex_none().size(px(5.0)).rounded_full().bg(color))
            .child(if has_fix { "Fix" } else { "Why" })
            .child(
                // Explanation flyout (only visible while hovering the badge).
                div()
                    .absolute()
                    .top(px(CTRL_PX + 4.0))
                    .right_0()
                    .w(px(230.0))
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(t.bg_elevated)
                    .border_1()
                    .border_color(t.border)
                    .text_size(px(11.0))
                    .text_color(t.text_primary)
                    .opacity(0.0)
                    .group_hover(group, |st| st.opacity(1.0))
                    .child(message),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| this.apply_lint_fix(&d, cx)))
    }

    fn render_insert_strip(&self, f: &Frame, cx: &mut Context<Self>) -> Option<Div> {
        let t = f.theme;
        let chips: Vec<Stateful<Div>> = OPTIONAL_BLOCKS
            .iter()
            .copied()
            .filter(|b| b.insertable(&f.doc))
            .enumerate()
            .map(|(i, block)| {
                div()
                    .id(("insert", i))
                    .h(px(22.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .border_1()
                    .border_color(t.border)
                    .text_xs()
                    .whitespace_nowrap()
                    .text_color(t.text_muted)
                    .cursor_pointer()
                    .hover(move |st| st.bg(t.bg_hover).text_color(t.text_primary))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(format!("+ {}", block.label()))
                    .on_click(cx.listener(move |this, _, window, cx| this.insert_block(block, window, cx)))
            })
            .collect();
        (!chips.is_empty()).then(|| {
            div()
                .max_w(px(LETTER_WIDTH_PT * f.s))
                .flex()
                .flex_wrap()
                .justify_center()
                .items_center()
                .gap(px(6.0))
                .child(div().text_xs().text_color(t.text_muted.opacity(0.8)).child("Add to memo"))
                .children(chips)
        })
    }
}

/// Where the inline "+ Add ..." prompts go on `page` (block, x, y in points): `+ Add Reference`
/// in the blank line under SUBJECT:, and the missing closing elements (signature block at
/// 4.5", attachments, cc:) stacked below the last printed content of the final page.
fn ghost_prompts(f: &Frame, page: usize, geoms: &[(usize, BlockGeom)]) -> Vec<(Block, f32, f32)> {
    let mut out = Vec::new();
    let doc = &f.doc;
    let m = f.rendered.metrics.margins;
    let lh = f.rendered.line_height_pt;
    let on_page = || geoms.iter().map(|(_, g)| g).filter(|g| g.page == page);
    if Block::References.insertable(doc)
        && let Some(subject) = on_page().find(|g| g.block == Block::Subject)
    {
        out.push((Block::References, m.left_pt, subject.y1));
    }
    if page + 1 == f.rendered.pages.len() {
        let mut y = on_page().map(|g| g.y1).fold(m.top_to_date_pt, f32::max) + lh;
        let limit = LETTER_HEIGHT_PT - m.bottom_pt.min(54.0) - lh;
        for (block, x) in [
            (Block::Signature, SIGNATURE_X_PT),
            (Block::Attachments, m.left_pt),
            (Block::CourtesyCopies, m.left_pt),
        ] {
            if block.insertable(doc) && y <= limit {
                out.push((block, x, y));
                y += lh * 1.5;
            }
        }
    }
    out
}

/// One printed run of text, absolutely positioned on the sheet.
fn printed_element(el: &RenderedElement, s: f32, shift: f32, ink: Hsla, squiggle: Option<Hsla>) -> Div {
    let lh = line_height_pt(el.font_size_pt) * s;
    let family = match el.font {
        FontFace::TimesRoman => "Times New Roman",
        FontFace::CopperplateGothicBold => "Copperplate Gothic Bold",
    };
    let mut node = div()
        .absolute()
        .left(px(el.x_pt * s))
        .top(px(el.y_pt * s + shift))
        .w(px(el.width_pt * s + 1.0))
        .h(px(lh))
        .font_family(family)
        .text_size(px(el.font_size_pt * s))
        .line_height(px(lh))
        .whitespace_nowrap()
        .text_color(ink)
        .child(el.text.clone());
    if el.font == FontFace::CopperplateGothicBold {
        node = node.font_weight(FontWeight::BOLD);
    }
    if el.underline {
        node = node.underline();
    }
    if let Some(color) = squiggle
        && el.kind != ElementKind::ParagraphLabel
    {
        node = node.text_decoration_1().text_decoration_wavy().text_decoration_color(color);
    }
    node
}

fn gutter_button(id: &'static str, label: &'static str, on: bool, t: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(CTRL_PX))
        .w(px(CTRL_PX))
        .px(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(if on { t.accent.opacity(0.6) } else { t.border })
        .bg(if on { t.accent.opacity(0.14) } else { t.bg_elevated })
        .text_size(px(11.0))
        .whitespace_nowrap()
        .text_color(if on { t.accent } else { t.text_muted })
        .cursor_pointer()
        .hover(move |st| st.bg(t.bg_hover).text_color(t.text_primary))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(label)
}

/// Paragraph controls: `↑ ↓ +` over `← → ×`.
fn grid(buttons: Vec<Stateful<Div>>) -> Div {
    div()
        .w(px(CTRL_PX * 3.0 + 4.0))
        .flex()
        .flex_wrap()
        .justify_end()
        .gap(px(2.0))
        .children(buttons)
}

impl Render for DocumentCanvas {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(f) = self.frame(cx) else {
            return div().id("canvas-scroll");
        };
        let t = f.theme;

        self.sync_inputs(&f, window, cx);

        if let Some((block, target, select)) = self.pending_focus.take()
            && block.present(&f.doc)
        {
            self.activate(block, target, select, window, cx);
        }

        // Leaving the active block (click elsewhere, Tab out, modal opened) ends inline editing.
        if let Some(block) = self.active {
            if !block.present(&f.doc) && !matches!(block, Block::Paragraph(_)) && !self.any_input_focused(block, window, cx) {
                self.active = None;
            } else if self.any_input_focused(block, window, cx) {
                self.had_focus = true;
            } else if self.had_focus {
                self.active = None;
                self.had_focus = false;
            }
        }
        if let Some(Block::Paragraph(id)) = self.active
            && !f.doc.paragraphs.iter().any(|p| p.id == id)
        {
            self.active = None;
        }

        let map = element_blocks(&f.rendered, &f.doc);
        let geoms = block_geoms(&f.rendered, &map, &f.doc);
        let placement = self.placement(&f, &geoms, &map, cx);
        let indexed: Vec<(usize, BlockGeom)> = geoms.iter().copied().enumerate().collect();

        let sheets: Vec<_> = (0..f.rendered.pages.len())
            .map(|i| self.render_sheet(&f, i, &map[i], &indexed, placement.as_ref(), cx))
            .collect();
        let strip = self.render_insert_strip(&f, cx);
        let scroll = self
            .workspace
            .upgrade()
            .map(|ws| ws.read(cx).preview.scroll.clone());

        div()
            .id("canvas-scroll")
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .bg(t.bg_canvas)
            .when(!f.zoomed, |el| el.overflow_y_scroll())
            .when(f.zoomed, |el| el.overflow_scroll())
            .when_some(scroll, |el, s| el.track_scroll(&s))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.deactivate_and_blur(window, cx)),
            )
            .child(
                div()
                    .min_w_full()
                    .py(px(CANVAS_PAD_Y_PX))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(SHEET_GAP_PX))
                    .children(sheets)
                    .children(strip),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::{DocumentKind, Paragraph, instantiate_template};
    use mfr_layout::layout_document;

    fn official() -> MfrDocument {
        let mut d = instantiate_template("mfr-meeting");
        d.set_document_kind(DocumentKind::OfficialMemo, None);
        d.signature = Some(starter_signature());
        d
    }

    fn els_for<'a>(r: &'a RenderedDocument, map: &[Vec<Option<Block>>], block: Block) -> Vec<&'a RenderedElement> {
        r.pages
            .iter()
            .zip(map)
            .flat_map(|(p, m)| p.elements.iter().zip(m))
            .filter(|(_, b)| **b == Some(block))
            .map(|(e, _)| e)
            .collect()
    }

    #[test]
    fn every_printed_element_maps_to_a_block() {
        let doc = official();
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        for (page, m) in r.pages.iter().zip(&map) {
            for (el, b) in page.elements.iter().zip(m) {
                if !matches!(el.kind, ElementKind::PageNumber | ElementKind::FileDesignator) {
                    assert!(b.is_some(), "{:?} {:?}", el.kind, el.text);
                }
            }
        }
        let geoms = block_geoms(&r, &map, &doc);
        for p in &doc.paragraphs {
            assert!(geoms.iter().any(|g| g.block == Block::Paragraph(p.id)), "paragraph has a slot");
        }
        let subject = geoms.iter().find(|g| g.block == Block::Subject).unwrap();
        let date = geoms.iter().find(|g| g.block == Block::Date).unwrap();
        assert!(date.y1 <= subject.y0, "date above subject");
    }

    #[test]
    fn empty_lone_paragraph_still_gets_a_click_slot() {
        let mut doc = MfrDocument::new_mfr("Test");
        doc.paragraphs = vec![Paragraph::new(0, "")];
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let geoms = block_geoms(&r, &map, &doc);
        let slot = geoms.iter().find(|g| g.block == Block::Paragraph(doc.paragraphs[0].id)).unwrap();
        let subject = geoms.iter().find(|g| g.block == Block::Subject).unwrap();
        assert!(slot.y0 > subject.y1);
    }

    #[test]
    fn click_on_paragraph_lands_caret_under_pointer() {
        let mut doc = MfrDocument::new_mfr("Test");
        doc.paragraphs = vec![
            Paragraph::new(0, "Alpha bravo charlie."),
            Paragraph::new(0, "Delta echo foxtrot."),
        ];
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let block = Block::Paragraph(doc.paragraphs[1].id);
        let els = els_for(&r, &map, block);
        let text_el = els.iter().find(|e| e.kind == ElementKind::ParagraphText).unwrap();
        // Click just past "Delta ".
        let dx = text_width_pt("Delta ", text_el.font_size_pt) + 0.5;
        let (input, off) = click_target(block, &doc, &els, text_el.x_pt + dx, text_el.y_pt + 2.0).unwrap();
        assert_eq!(input, InputRef::Paragraph(doc.paragraphs[1].id));
        assert_eq!(off, "Delta ".len());
        // Clicking the label goes to the start of the text.
        let label = els.iter().find(|e| e.kind == ElementKind::ParagraphLabel).unwrap();
        let (_, off) = click_target(block, &doc, &els, label.x_pt + 1.0, label.y_pt + 2.0).unwrap();
        assert_eq!(off, 0);
    }

    #[test]
    fn click_on_signature_title_targets_title_field() {
        let doc = official();
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let els = els_for(&r, &map, Block::Signature);
        let sig = doc.signature.as_ref().unwrap();
        let title_el = els
            .iter()
            .find(|e| e.text == sig.title_or_office_line)
            .expect("title line printed");
        let (input, off) = click_target(Block::Signature, &doc, &els, title_el.x_pt + 0.1, title_el.y_pt + 2.0).unwrap();
        assert_eq!(input, InputRef::Field(Field::SigTitle));
        assert_eq!(off, 0);
    }

    #[test]
    fn overlay_rows_follow_afh_positions() {
        let doc = official();
        let r = layout_document(&doc);
        let m = r.metrics.margins;
        let size = r.metrics.font_size_pt;
        let right = LETTER_WIDTH_PT - m.right_pt;
        let rows = overlay_rows(Block::Subject, &doc, &[], m.left_pt, right, size);
        assert_eq!(rows[0].label.as_ref().unwrap().0, "SUBJECT:  ");
        assert!((rows[0].input_x - (m.left_pt + text_width_pt("SUBJECT:  ", size))).abs() < 1e-3);
        let sig = overlay_rows(Block::Signature, &doc, &[], m.left_pt, right, size);
        assert_eq!(sig.len(), 3);
        assert!(sig.iter().all(|r| (r.input_x - SIGNATURE_X_PT).abs() < 1e-3), "signature at 4.5\"");
        let from = overlay_rows(Block::From, &doc, &[], m.left_pt, right, size);
        assert_eq!(from.len(), 3);
        assert_eq!(from[1].input_x, from[0].input_x, "address lines align under the org symbol");
    }

    const GENERAL: &str = "MARTEL R. WESTHALLER III, Brigadier General, USAF, MC";

    #[test]
    fn long_single_signature_overlay_follows_the_shifted_block_and_stays_on_paper() {
        let mut doc = official();
        doc.authority_line = Some("FOR THE COMMANDER".into());
        doc.signature.as_mut().unwrap().name_line = GENERAL.into();
        doc.signature.as_mut().unwrap().electronic_signed_stamp = true;
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let m = r.metrics.margins;
        let size = r.metrics.font_size_pt;
        let right = LETTER_WIDTH_PT - m.right_pt;
        let printed = els_for(&r, &map, Block::Signature);
        let name_el = printed.iter().find(|e| e.text == GENERAL).expect("name printed on one line");
        assert!(name_el.x_pt < SIGNATURE_X_PT);
        // The stamp of a shifted lone signer is not mistaken for the junior's.
        assert!(printed.iter().any(|e| e.kind == ElementKind::SignedStamp));
        assert!(els_for(&r, &map, Block::JuniorSignature).is_empty());

        let rows = overlay_rows(Block::Signature, &doc, &printed, m.left_pt, right, size);
        assert_eq!(rows.len(), 3);
        for row in &rows {
            assert!((row.input_x - name_el.x_pt).abs() < 1e-3, "inputs start where the name prints");
            assert!(row.right <= right + 1e-3 && row.right > row.input_x);
        }
        assert!((rows[0].right - rows[0].input_x - text_width_pt(GENERAL, size)).abs() < 1.0);
        let auth = overlay_rows(Block::Authority, &doc, &[], m.left_pt, right, size);
        assert!((auth[0].input_x - name_el.x_pt).abs() < 1e-3, "authority line moves with the block");
    }

    #[test]
    fn dual_signature_overlays_never_overlap() {
        let mut doc = official();
        doc.signature.as_mut().unwrap().name_line = GENERAL.into();
        let mut junior = starter_signature();
        junior.name_line = GENERAL.into();
        junior.electronic_signed_stamp = true;
        doc.dual_signature_left = Some(junior);
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let m = r.metrics.margins;
        let size = r.metrics.font_size_pt;
        let right = LETTER_WIDTH_PT - m.right_pt;
        let primary = overlay_rows(Block::Signature, &doc, &els_for(&r, &map, Block::Signature), m.left_pt, right, size);
        let junior = overlay_rows(Block::JuniorSignature, &doc, &els_for(&r, &map, Block::JuniorSignature), m.left_pt, right, size);
        assert!(primary.iter().all(|r| (r.input_x - SIGNATURE_X_PT).abs() < 1e-3 && r.right <= right + 1e-3));
        assert!(junior.iter().all(|r| (r.input_x - m.left_pt).abs() < 1e-3));
        let junior_right = junior.iter().map(|r| r.right).fold(0.0, f32::max);
        assert!(junior_right + 18.0 <= SIGNATURE_X_PT + 1e-3, "0.25\" gutter before 4.5\"");
        // The stamp left of 4.5" in a dual layout still belongs to the junior signer.
        assert!(els_for(&r, &map, Block::JuniorSignature).iter().any(|e| e.kind == ElementKind::SignedStamp));
    }

    #[test]
    fn list_items_reorder_with_metadata() {
        let mut doc = official();
        Field::Attachments.write(&mut doc, "Minutes\nRoster\nAgenda");
        doc.attachments[0].notal = true;
        let text = Field::Attachments.read(&doc);
        let caret = text.find("Minutes").unwrap() + 2;
        let idx = item_index_at(&text, caret);
        assert_eq!(idx, 0);
        assert_eq!(move_list_item(&mut doc, Field::Attachments, idx, true), None, "already first");
        assert_eq!(move_list_item(&mut doc, Field::Attachments, idx, false), Some(1));
        assert_eq!(Field::Attachments.read(&doc), "Roster\nMinutes\nAgenda");
        assert!(doc.attachments[1].notal, "metadata travels with the item");
        assert_eq!(item_start("Roster\nMinutes\nAgenda", 2), "Roster\nMinutes\n".len());
        assert_eq!(item_index_at("a\nb\nc", 4), 2);
        assert!(!is_reorderable_list(Field::Subject));
    }

    #[test]
    fn optional_blocks_insert_and_remove_per_afh_rules() {
        let mut mfr = MfrDocument::new_mfr("Test");
        assert!(!Block::From.insertable(&mfr), "MFRs omit FROM:");
        assert!(!Block::Authority.insertable(&mfr), "authority line is Official Memo only");
        assert!(Block::Attention.insertable(&mfr));
        assert!(Block::Attention.insert(&mut mfr, None));
        assert!(Block::Attention.present(&mfr));
        assert!(Block::Attention.remove(&mut mfr));
        assert!(!Block::Attention.present(&mfr));

        let mut memo = official();
        assert!(!Block::From.removable(&memo), "FROM: required on Official Memos");
        memo.authority_line = None;
        assert!(Block::Authority.insertable(&memo));
        assert!(!Block::Authority.insert(&mut memo, None));
        assert_eq!(memo.authority_line.as_deref(), Some("FOR THE COMMANDER"));
        memo.signature = None;
        assert!(!Block::JuniorSignature.insertable(&memo), "dual needs a primary signer");
        Block::Signature.insert(&mut memo, None);
        assert!(Block::JuniorSignature.insertable(&memo));
        assert!(Block::Signature.remove(&mut memo));
        assert!(memo.dual_signature_left.is_none());
    }

    #[test]
    fn reading_order_crosses_blocks() {
        let doc = official();
        let order = input_order(&doc);
        let pos = |i: InputRef| order.iter().position(|(_, x)| *x == i).unwrap();
        assert!(pos(InputRef::Field(Field::Date)) < pos(InputRef::Field(Field::Subject)));
        let first_para = InputRef::Paragraph(doc.paragraphs[0].id);
        assert_eq!(pos(first_para), pos(InputRef::Field(Field::Subject)) + 1 + usize::from(!doc.references.is_empty()));
        assert!(pos(InputRef::Field(Field::SigName)) > pos(first_para));
    }

    #[test]
    fn lint_targets_map_to_blocks() {
        let doc = official();
        assert_eq!(Block::for_target(&DiagnosticTarget::Header("SUBJECT"), &doc), Some(Block::Subject));
        assert_eq!(Block::for_target(&DiagnosticTarget::Signature, &doc), Some(Block::Signature));
        let id = doc.paragraphs[0].id;
        assert_eq!(Block::for_target(&DiagnosticTarget::Paragraph(id), &doc), Some(Block::Paragraph(id)));
        assert_eq!(Block::for_target(&DiagnosticTarget::Document, &doc), None);
    }

    #[test]
    fn blank_paper_clicks_resolve_like_a_word_processor() {
        let doc = official();
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let geoms = block_geoms(&r, &map, &doc);
        let find = |b: Block| *geoms.iter().find(|g| g.block == b).unwrap();
        let subject = find(Block::Subject);
        // Inside the subject line.
        let mid = (subject.y0 + subject.y1) / 2.0;
        assert_eq!(blank_click_block(&geoms, 0, mid, &doc), Some((Block::Subject, false)));
        // Just under the subject (blank line before paragraph 1) stays on the subject.
        assert_eq!(blank_click_block(&geoms, 0, subject.y1 + 1.0, &doc).unwrap().0, Block::Subject);
        // Just below the last paragraph lands at its end.
        let last = Block::Paragraph(doc.paragraphs.last().unwrap().id);
        let lg = geoms.iter().rfind(|g| g.block == last).copied().unwrap();
        assert_eq!(blank_click_block(&geoms, lg.page, lg.y1 + 2.0, &doc), Some((last, true)));
        // Just above the next closing block goes to that block instead.
        if let Some(next) = geoms
            .iter()
            .filter(|g| g.page == lg.page && g.y0 > lg.y1)
            .min_by(|a, b| a.y0.total_cmp(&b.y0))
        {
            assert_eq!(blank_click_block(&geoms, lg.page, next.y0 - 1.0, &doc), Some((next.block, false)));
        }
        // Far below everything on the last page goes to the nearest block above.
        let last_page = r.pages.len() - 1;
        let (block, _) = blank_click_block(&geoms, last_page, LETTER_HEIGHT_PT - 10.0, &doc).unwrap();
        assert!(block.present(&doc));
    }

    #[test]
    fn cyclers_wrap() {
        assert_eq!(next_date_format(DateFormat::Civilian), DateFormat::MilitaryLong);
        assert_eq!(next_letterhead_mode(&LetterheadMode::PlainBond), LetterheadMode::ComputerGenerated);
        assert_eq!(offset_for_x("abc", -5.0, 12.0), 0);
        assert_eq!(offset_for_x("abc", 1000.0, 12.0), 3);
    }
}
