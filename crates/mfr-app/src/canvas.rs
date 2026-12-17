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
    canvas, deferred, div, hsla, img, point, prelude::*, px,
};
use mfr_core::{
    AttachmentItem, CourtesyCopyItem, DateFormat, DocumentKind, IndorsementBlock, LetterheadMode,
    MfrDocument, OriginAddress, PersonRecord, ReferenceItem, SignatureBlock,
};
use mfr_layout::{
    DUAL_SIGNATURE_GUTTER_PT, ElementKind, FontFace, INCH_PT, LETTER_HEIGHT_PT, LETTER_WIDTH_PT,
    PageMargins, RenderedDocument, RenderedElement, SIGNATURE_X_PT, TextAlign,
    dual_signature_columns_pt, line_height_pt, single_signature_x_pt, text_width_pt,
};
use mfr_lint::{Diagnostic, DiagnosticTarget, Severity, apply_fix};
use uuid::Uuid;

use crate::editor::{self, Field, FocusTarget, empty_signature};
use crate::modals::people::{InsertTarget, has_unsaved_signature_person};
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
    /// Indorsement heading (`1st Ind, ORG/SYMBOL` + date, optional `MEMORANDUM FOR`),
    /// tracked by the indorsement id.
    IndHeading(Uuid),
    /// One body paragraph of an indorsement: `(indorsement id, paragraph id)`.
    IndParagraph(Uuid, Uuid),
    /// The indorsement's signature block.
    IndSignature(Uuid),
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
    /// A field of the indorsement with this id.
    Ind(Uuid, IndField),
}

/// Editable parts of an [`IndorsementBlock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndField {
    Office,
    MemoFor,
    Para(Uuid),
    SigName,
    SigTitle,
    SigOrg,
}

/// MFRs use the modified 2-line signature block (name, `ORG/SYMBOL`); no organization line.
fn is_mfr(doc: &MfrDocument) -> bool {
    doc.kind.omits_from_line()
}

fn indorsement(doc: &MfrDocument, id: Uuid) -> Option<&IndorsementBlock> {
    doc.indorsements.iter().find(|i| i.id == id)
}

fn indorsement_mut(doc: &mut MfrDocument, id: Uuid) -> Option<&mut IndorsementBlock> {
    doc.indorsements.iter_mut().find(|i| i.id == id)
}

/// Current text of one indorsement field.
pub fn ind_read(doc: &MfrDocument, id: Uuid, field: IndField) -> String {
    let Some(ind) = indorsement(doc, id) else { return String::new() };
    let sig = ind.signature.as_ref();
    match field {
        IndField::Office => ind.office_symbol.clone(),
        IndField::MemoFor => ind.memorandum_for.clone(),
        IndField::Para(pid) => ind
            .paragraphs
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.text.clone())
            .unwrap_or_default(),
        IndField::SigName => sig.map(|s| s.name_line.clone()).unwrap_or_default(),
        IndField::SigTitle => sig.map(|s| s.title_or_office_line.clone()).unwrap_or_default(),
        IndField::SigOrg => sig.and_then(|s| s.organization_line.clone()).unwrap_or_default(),
    }
}

/// Writes one indorsement field (creating the signature block on first use).
pub fn ind_write(doc: &mut MfrDocument, id: Uuid, field: IndField, text: &str) {
    let Some(ind) = indorsement_mut(doc, id) else { return };
    fn sig(ind: &mut IndorsementBlock) -> &mut SignatureBlock {
        ind.signature.get_or_insert_with(empty_signature)
    }
    match field {
        IndField::Office => ind.office_symbol = text.to_string(),
        IndField::MemoFor => ind.memorandum_for = text.to_string(),
        IndField::Para(pid) => {
            if let Some(p) = ind.paragraphs.iter_mut().find(|p| p.id == pid) {
                p.text = text.to_string();
            }
        }
        IndField::SigName => sig(ind).name_line = text.to_string(),
        IndField::SigTitle => sig(ind).title_or_office_line = text.to_string(),
        IndField::SigOrg => {
            sig(ind).organization_line = Some(text.trim()).filter(|t| !t.is_empty()).map(str::to_string);
        }
    }
}

/// Renumbers indorsements `1st Ind`, `2d Ind`, ... in list order.
fn renumber_indorsements(doc: &mut MfrDocument) {
    for (i, ind) in doc.indorsements.iter_mut().enumerate() {
        ind.number = u8::try_from(i + 1).unwrap_or(u8::MAX);
    }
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
            Block::IndHeading(_) | Block::IndParagraph(..) | Block::IndSignature(_) => &[],
        }
    }

    /// Every input of this block in `doc`, in visual order. MFR signature blocks have no
    /// organization line (AFH 33-337 modified 2-line block), so it is not offered there.
    pub fn inputs(self, doc: &MfrDocument) -> Vec<InputRef> {
        match self {
            Block::Paragraph(id) => vec![InputRef::Paragraph(id)],
            Block::IndHeading(i) => vec![InputRef::Ind(i, IndField::Office), InputRef::Ind(i, IndField::MemoFor)],
            Block::IndParagraph(i, p) => vec![InputRef::Ind(i, IndField::Para(p))],
            Block::IndSignature(i) => [IndField::SigName, IndField::SigTitle, IndField::SigOrg]
                .into_iter()
                .map(|f| InputRef::Ind(i, f))
                .collect(),
            b => b
                .fields()
                .iter()
                .filter(|&&f| !(is_mfr(doc) && matches!(f, Field::SigOrg | Field::DualOrg)))
                .map(|&f| InputRef::Field(f))
                .collect(),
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
            Block::IndHeading(_) => "Indorsement",
            Block::IndParagraph(..) => "Indorsement Paragraph",
            Block::IndSignature(_) => "Indorsement Signature",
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
            Block::IndHeading(i) => indorsement(doc, i).is_some(),
            Block::IndParagraph(i, p) => indorsement(doc, i).is_some_and(|ind| ind.paragraphs.iter().any(|q| q.id == p)),
            Block::IndSignature(i) => indorsement(doc, i).is_some_and(|ind| ind.signature.is_some()),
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
            | Block::Distribution
            | Block::IndSignature(_) => true,
            Block::IndHeading(i) => indorsement(doc, i).is_some(),
            Block::IndParagraph(i, _) => indorsement(doc, i).is_some_and(|ind| ind.paragraphs.len() > 1),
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
            Block::IndHeading(i) => {
                doc.indorsements.retain(|ind| ind.id != i);
                renumber_indorsements(doc);
            }
            Block::IndParagraph(i, p) => {
                if let Some(ind) = indorsement_mut(doc, i) {
                    ind.paragraphs.retain(|q| q.id != p);
                }
            }
            Block::IndSignature(i) => {
                if let Some(ind) = indorsement_mut(doc, i) {
                    ind.signature = None;
                }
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
                    None => starter_signature(doc.kind),
                });
                author.is_none()
            }
            Block::JuniorSignature => {
                doc.dual_signature_left = Some(starter_signature(doc.kind));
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

/// Placeholder signature block in the AFH 33-337 shape for `kind`: the modified 2-line block
/// (`FIRST M. LAST` / `ORG/SYMBOL`) on MFRs, the 3-line block (name, rank, service / duty
/// title / organization) on Official Memorandums.
pub fn starter_signature(kind: DocumentKind) -> SignatureBlock {
    if kind.omits_from_line() {
        SignatureBlock {
            name_line: "FIRST M. LAST".into(),
            title_or_office_line: "ORG/SYMBOL".into(),
            ..empty_signature()
        }
    } else {
        SignatureBlock {
            name_line: "FIRST M. LAST, Rank, USAF".into(),
            title_or_office_line: "Duty Title".into(),
            organization_line: Some("Organization".into()),
            ..empty_signature()
        }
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
    for ind in &doc.indorsements {
        blocks.push(Block::IndHeading(ind.id));
        blocks.extend(ind.paragraphs.iter().map(|p| Block::IndParagraph(ind.id, p.id)));
        blocks.push(Block::IndSignature(ind.id));
    }
    blocks
        .into_iter()
        .filter(|b| b.present(doc))
        .flat_map(|b| b.inputs(doc).into_iter().map(move |i| (b, i)))
        .collect()
}

/// Block owning a laid-out element of the basic memorandum. `paragraph` is the 0-based
/// paragraph index the element belongs to. Page numbers and the file designator are not
/// editable on the sheet.
pub fn block_for_element(el: &RenderedElement, paragraph: usize, doc: &MfrDocument) -> Option<Block> {
    Some(match el.kind {
        ElementKind::LetterheadDepartment | ElementKind::LetterheadOrganization => Block::Letterhead,
        // Compact Note MFR: `MR:` is the label of the (single) note paragraph.
        ElementKind::MemorandumFor if doc.kind == DocumentKind::MfrCompactNote => {
            Block::Paragraph(doc.paragraphs.first()?.id)
        }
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
        // Junior stamp always sits at the left margin (<= 1.5"), whereas the primary column
        // (even when shifted left for a long name in a dual layout) starts well past 2.25".
        ElementKind::SignedStamp
            if doc.dual_signature_left.is_some() && el.x_pt < 2.25 * INCH_PT =>
        {
            Block::JuniorSignature
        }
        ElementKind::SignedStamp | ElementKind::SignatureBlock => Block::Signature,
        ElementKind::JuniorSignatureBlock => Block::JuniorSignature,
        ElementKind::Attachments => Block::Attachments,
        ElementKind::CourtesyCopies => Block::CourtesyCopies,
        ElementKind::Distribution => Block::Distribution,
        ElementKind::FileDesignator | ElementKind::PageNumber => return None,
        // Indorsement and decision-block elements are distinct from the basic memorandum's
        // (no aliasing onto its paragraphs/signature); not yet editable on the sheet.
        ElementKind::IndorsementHeading
        | ElementKind::IndorsementParagraphLabel
        | ElementKind::IndorsementParagraphText
        | ElementKind::IndorsementSignature
        | ElementKind::DecisionHeading
        | ElementKind::DecisionChoice
        | ElementKind::DecisionSignature => return None,
    })
}

/// Block owning an element of indorsement `ind` (heading, body paragraph, signature).
fn indorsement_element_block(el: &RenderedElement, paragraph: usize, ind: &IndorsementBlock) -> Option<Block> {
    Some(match el.kind {
        ElementKind::IndorsementHeading | ElementKind::MemorandumFor | ElementKind::Date => {
            Block::IndHeading(ind.id)
        }
        ElementKind::IndorsementParagraphLabel
        | ElementKind::IndorsementParagraphText
        | ElementKind::ParagraphLabel
        | ElementKind::ParagraphText => {
            Block::IndParagraph(ind.id, ind.paragraphs.get(paragraph)?.id)
        }
        ElementKind::IndorsementSignature
        | ElementKind::SignedStamp
        | ElementKind::SignatureBlock
        | ElementKind::JuniorSignatureBlock => Block::IndSignature(ind.id),
        _ => return None,
    })
}

/// Whether `el` is the first heading line of `ind`: `1st Ind, ORG/SYMBOL` (AFH 33-337 p. 182),
/// `1st Ind to ORIG/SYMBOL, ...` (separate page, p. 183), or a bare `1st Ind`.
fn starts_indorsement(el: &RenderedElement, ind: &IndorsementBlock) -> bool {
    if !matches!(el.kind, ElementKind::IndorsementHeading | ElementKind::MemorandumFor) {
        return false;
    }
    let label = ind.ordinal_label();
    el.text
        .strip_prefix(&label)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(',') || rest.starts_with(" to "))
}

/// Block of every element, per page. Indorsements use their own element kinds
/// (`IndorsementHeading`, `IndorsementParagraph*`, `IndorsementSignature`), and the walk tracks
/// which indorsement section it is in so elements map to the right indorsement block and never
/// alias onto main-memo blocks. Paragraph indices follow the running label count of each section
/// (a lone, unnumbered paragraph is index 0).
pub fn element_blocks(rendered: &RenderedDocument, doc: &MfrDocument) -> Vec<Vec<Option<Block>>> {
    let mut labels_seen = 0usize;
    // Index of the indorsement being walked (None = basic memorandum).
    let mut section: Option<usize> = None;
    rendered
        .pages
        .iter()
        .map(|page| {
            page.elements
                .iter()
                .map(|el| {
                    let next = section.map_or(0, |k| k + 1);
                    if doc.indorsements.get(next).is_some_and(|ind| starts_indorsement(el, ind)) {
                        section = Some(next);
                        labels_seen = 0;
                    }
                    if matches!(
                        el.kind,
                        ElementKind::ParagraphLabel | ElementKind::IndorsementParagraphLabel
                    ) {
                        labels_seen += 1;
                    }
                    let paragraph = labels_seen.saturating_sub(1);
                    match section.and_then(|k| doc.indorsements.get(k)) {
                        Some(ind) => indorsement_element_block(el, paragraph, ind),
                        None => block_for_element(el, paragraph, doc),
                    }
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

    // Same for empty indorsement paragraphs: one line below the previous paragraph or the
    // indorsement heading.
    for ind in &doc.indorsements {
        for (i, p) in ind.paragraphs.iter().enumerate() {
            let block = Block::IndParagraph(ind.id, p.id);
            if out.iter().any(|g| g.block == block) {
                continue;
            }
            let anchor = ind.paragraphs[..i]
                .iter()
                .rev()
                .find_map(|q| out.iter().rfind(|g| g.block == Block::IndParagraph(ind.id, q.id)))
                .or_else(|| out.iter().rfind(|g| g.block == Block::IndHeading(ind.id)))
                .copied();
            let Some(a) = anchor else { continue };
            let left = if rendered.pages.get(a.page).is_some_and(|p| p.is_continuation) {
                PageMargins::standard().left_pt
            } else {
                margins.left_pt
            };
            out.push(BlockGeom {
                block,
                page: a.page,
                x0: left,
                y0: a.y1 + lh,
                x1: LETTER_WIDTH_PT - margins.right_pt,
                y1: a.y1 + 2.0 * lh,
            });
        }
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

    /// Blank line (keeps the editor on the printed baseline grid).
    fn spacer(left: f32) -> Self {
        Self { label: None, input_x: left, right: left, input: None, copperplate: None }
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

/// A body paragraph row: printed label (`1.`, `a.`, or `MR:` on Compact Notes) then the input
/// on the text's first-line indent.
fn paragraph_row(els: &[&RenderedElement], input: InputRef, left: f32, right_edge: f32, size: f32) -> OverlayRow {
    let label = els
        .iter()
        .find(|e| matches!(e.kind, ElementKind::ParagraphLabel | ElementKind::MemorandumFor));
    let text_x = els
        .iter()
        .find(|e| e.kind == ElementKind::ParagraphText)
        .map(|e| e.x_pt)
        .or_else(|| label.map(|l| l.x_pt + l.width_pt + text_width_pt("  ", size)))
        .unwrap_or(left);
    OverlayRow {
        label: label.map(|l| (l.text.clone(), l.x_pt, l.underline)),
        input_x: text_x,
        right: right_edge,
        input: Some(input),
        copperplate: None,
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
        Block::MemoFor => match doc.kind {
            // Compact Note MFR header (AFH 33-337 p. 188).
            DocumentKind::MfrCompactNote => {
                vec![OverlayRow::labeled("MR:  ", left, f(Field::MemoFor), size, right_edge)]
            }
            // Explanatory Note MFR: `MEMO FOR RECORD`, or the record-copy marker typed as the
            // entry itself (`MR ATTACHED` / `MR ON REVERSE`), which then prints alone.
            DocumentKind::MfrExplanatoryNote => {
                let entry = doc.memorandum_for.first().map(|s| s.trim().to_ascii_uppercase());
                if entry.as_deref().is_some_and(|e| e.starts_with("MR ")) {
                    vec![OverlayRow::input(f(Field::MemoFor), left, right_edge)]
                } else {
                    vec![OverlayRow::labeled("MEMO FOR ", left, f(Field::MemoFor), size, right_edge)]
                }
            }
            _ => vec![OverlayRow::labeled(memo_label, left, f(Field::MemoFor), size, right_edge)],
        },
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
        Block::Paragraph(id) => vec![paragraph_row(els, InputRef::Paragraph(id), left, right_edge, size)],
        Block::IndParagraph(i, p) => {
            vec![paragraph_row(els, InputRef::Ind(i, IndField::Para(p)), left, right_edge, size)]
        }
        Block::IndHeading(i) => {
            let Some(ind) = indorsement(doc, i) else { return Vec::new() };
            let label = ind.ordinal_label();
            // Keep the printed date (flush right) visible beside the live editor.
            let date_x = els
                .iter()
                .find(|e| e.kind == ElementKind::Date)
                .map_or(right_edge - 90.0, |e| e.x_pt);
            let office_right = (date_x - 12.0).max(left + 72.0);
            let separate = els.iter().find(|e| e.kind == ElementKind::MemorandumFor && starts_indorsement(e, ind) && e.text.starts_with(&format!("{label} to ")));
            let mut rows = match separate {
                // AFH 33-337 p. 183 separate-page heading: reference line, blank, office.
                Some(head) => vec![
                    OverlayRow::heading(&head.text, left),
                    OverlayRow::spacer(left),
                    OverlayRow::input(InputRef::Ind(i, IndField::Office), left, office_right),
                ],
                None => vec![OverlayRow::labeled(
                    &format!("{label}, "),
                    left,
                    InputRef::Ind(i, IndField::Office),
                    size,
                    office_right,
                )],
            };
            rows.push(OverlayRow::spacer(left));
            rows.push(OverlayRow::labeled(memo_label, left, InputRef::Ind(i, IndField::MemoFor), size, right_edge));
            rows
        }
        Block::IndSignature(i) => {
            // A lone signer: a long name line moves the block left of 4.5" (p. 171).
            let x = indorsement(doc, i)
                .and_then(|ind| ind.signature.as_ref())
                .map_or(SIGNATURE_X_PT, |s| single_signature_x_pt(&s.name_line, left, right_edge, size));
            [IndField::SigName, IndField::SigTitle, IndField::SigOrg]
                .into_iter()
                .map(|fd| OverlayRow::input(InputRef::Ind(i, fd), x, right_edge))
                .collect()
        }
        Block::Authority => {
            let x = signature_column_x(doc, left, right_edge, size);
            vec![OverlayRow::input(f(Field::Authority), x, right_edge)]
        }
        Block::Signature | Block::JuniorSignature => {
            // Exactly the columns the layout prints: primary runs from its (possibly shifted)
            // x to the right margin, junior from the left margin to the gutter before primary,
            // so editing matches viewing and never overflows the paper or the other signer.
            let note = matches!(
                doc.kind,
                mfr_core::DocumentKind::MfrExplanatoryNote | mfr_core::DocumentKind::MfrCompactNote
            );
            let (junior_right, primary_x, primary_right) = match (&doc.dual_signature_left, &doc.signature) {
                (Some(j), Some(p)) if !note => dual_signature_columns_pt(j, p, left, right_edge, size),
                (None, Some(p)) if !note => (
                    SIGNATURE_X_PT - DUAL_SIGNATURE_GUTTER_PT,
                    single_signature_x_pt(&p.name_line, left, right_edge, size),
                    right_edge,
                ),
                _ => (SIGNATURE_X_PT - DUAL_SIGNATURE_GUTTER_PT, SIGNATURE_X_PT, right_edge),
            };
            let (x, right) = if block == Block::Signature {
                (primary_x, primary_right)
            } else {
                (left, junior_right)
            };
            block
                .inputs(doc)
                .into_iter()
                .map(|input| OverlayRow::input(input, x, right))
                .collect()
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
        (Some(primary), Some(junior)) if !note => {
            dual_signature_columns_pt(junior, primary, left, right_edge, size).1
        }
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
        InputRef::Ind(id, f) => ind_read(doc, id, f),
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
        .inputs(doc)
        .into_iter()
        .map(|i| (i, input_text(i, doc)))
        .collect();
    let first = sources.first()?.clone();
    let fallback = (first.0, first.1.len());

    // Label pieces (e.g. `SUBJECT:  `, `(a) `, `1.`, `MR:`) share a line with a value piece to
    // their right.
    let is_label = |e: &RenderedElement| {
        e.kind == ElementKind::ParagraphLabel
            || (matches!(block, Block::Paragraph(_)) && e.kind == ElementKind::MemorandumFor)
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
type IndInput = ((Uuid, IndField), Entity<TextInput>, [Subscription; 2]);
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
    people: Vec<PersonRecord>,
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
    /// Inline inputs of indorsement fields, created on demand.
    ind_inputs: Vec<IndInput>,
    active: Option<Block>,
    /// Lint badge whose explanation flyout is open (mouse over it).
    hovered_lint: Option<Block>,
    /// Indorsement whose "Pick Person" menu is open.
    person_menu: Option<Uuid>,
    /// Keyboard navigation moved focus: scroll the active block into view on the next frame.
    scroll_into_view: bool,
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
            ind_inputs: Vec::new(),
            active: None,
            hovered_lint: None,
            person_menu: None,
            scroll_into_view: false,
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
            InputRef::Ind(id, f) => self
                .ind_inputs
                .iter()
                .find(|(key, _, _)| *key == (id, f))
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
        self.scroll_into_view = true;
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
            self.person_menu = None;
        }
        self.active = Some(block);
        self.had_focus = false;
        match block {
            Block::Paragraph(_) => self.sync_paragraphs(&doc, false, window, cx),
            Block::IndHeading(_) | Block::IndParagraph(..) | Block::IndSignature(_) => {
                self.sync_ind_inputs(&doc, false, window, cx);
            }
            _ => {}
        }
        let Some((input, offset)) = target.or_else(|| {
            let first = *block.inputs(&doc).first()?;
            Some((first, input_text(first, &doc).len()))
        }) else {
            return;
        };
        if let Some(entity) = self.input_entity(input) {
            if !matches!(input, InputRef::Paragraph(_)) {
                let text = input_text(input, &doc);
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

    fn any_input_focused(&self, block: Block, doc: &MfrDocument, window: &Window, cx: &App) -> bool {
        block.inputs(doc).into_iter().any(|i| {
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
            self.scroll_into_view = true;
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
            block.inputs(&doc).last().map(|&i| (i, input_text(i, &doc).len()))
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

    /// Keeps one inline input per indorsement field (office, `MEMORANDUM FOR`, each paragraph,
    /// signature lines), creating them on demand and dropping those of removed indorsements.
    fn sync_ind_inputs(&mut self, doc: &MfrDocument, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let keys: Vec<(Uuid, IndField)> = doc
            .indorsements
            .iter()
            .flat_map(|ind| {
                let id = ind.id;
                [IndField::Office, IndField::MemoFor]
                    .into_iter()
                    .chain(ind.paragraphs.iter().map(|p| IndField::Para(p.id)))
                    .chain([IndField::SigName, IndField::SigTitle, IndField::SigOrg])
                    .map(move |f| (id, f))
            })
            .collect();
        let mut old = std::mem::take(&mut self.ind_inputs);
        let mut next = Vec::with_capacity(keys.len());
        for key in keys {
            let entry = match old.iter().position(|(k, _, _)| *k == key) {
                Some(pos) => old.swap_remove(pos),
                None => {
                    let placeholder = match key.1 {
                        IndField::Office => "ORG/SYMBOL",
                        IndField::MemoFor => "ORG/SYMBOL (optional)",
                        IndField::Para(_) => "Type indorsement text\u{2026}",
                        IndField::SigName => "FIRST M. LAST, Rank, USAF",
                        IndField::SigTitle => "Duty Title",
                        IndField::SigOrg => "optional",
                    };
                    let multiline = matches!(key.1, IndField::Para(_));
                    let input = cx.new(|cx| {
                        TextInput::new("", cx)
                            .placeholder(placeholder)
                            .multiline(multiline)
                            .capture_tab(true)
                    });
                    let sub = cx.subscribe_in(&input, window, move |this, input, ev, window, cx| {
                        this.on_ind_event(key, input, *ev, window, cx);
                    });
                    let obs = cx.observe(&input, |_, _, cx| cx.notify());
                    (key, input, [sub, obs])
                }
            };
            let focused = entry.1.read(cx).focus_handle(cx).is_focused(window);
            if force || !focused {
                let text = ind_read(doc, key.0, key.1);
                entry.1.update(cx, |i, cx| i.set_text(text, cx));
            }
            next.push(entry);
        }
        self.ind_inputs = next;
    }

    fn on_ind_event(
        &mut self,
        (id, field): (Uuid, IndField),
        input: &Entity<TextInput>,
        ev: TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = InputRef::Ind(id, field);
        match ev {
            TextInputEvent::Changed => {
                let text = input.read(cx).text().to_string();
                self.update_doc(cx, |d| ind_write(d, id, field, &text));
            }
            // Enter in an indorsement paragraph starts the next paragraph at the same depth.
            TextInputEvent::Enter if matches!(field, IndField::Para(_)) => {
                let IndField::Para(pid) = field else { return };
                let new_id = self
                    .update_doc(cx, |d| {
                        let ind = indorsement_mut(d, id)?;
                        let idx = ind.paragraphs.iter().position(|p| p.id == pid)?;
                        let para = mfr_core::Paragraph::new(ind.paragraphs[idx].depth, "");
                        let new_id = para.id;
                        ind.paragraphs.insert(idx + 1, para);
                        Some(new_id)
                    })
                    .flatten();
                if let Some(new_id) = new_id {
                    self.focus_ind_paragraph(id, new_id, false, window, cx);
                }
            }
            TextInputEvent::BackspaceAtStart if matches!(field, IndField::Para(_)) => {
                let IndField::Para(pid) = field else { return };
                let doc = self.document(cx);
                let prev = doc.as_ref().and_then(|d| {
                    let ind = indorsement(d, id)?;
                    let idx = ind.paragraphs.iter().position(|p| p.id == pid)?;
                    let empty = ind.paragraphs[idx].text.is_empty();
                    (empty && idx > 0).then(|| ind.paragraphs[idx - 1].id)
                });
                match prev {
                    Some(prev) => {
                        self.update_doc(cx, |d| Block::IndParagraph(id, pid).remove(d));
                        self.focus_ind_paragraph(id, prev, true, window, cx);
                    }
                    None => self.step_focus(me, false, window, cx),
                }
            }
            TextInputEvent::Enter | TextInputEvent::Tab | TextInputEvent::NavigateDown => {
                self.step_focus(me, true, window, cx);
            }
            TextInputEvent::ShiftTab | TextInputEvent::NavigateUp => self.step_focus(me, false, window, cx),
            _ => {}
        }
    }

    fn focus_ind_paragraph(&mut self, id: Uuid, pid: Uuid, at_end: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.document(cx) else { return };
        self.sync_ind_inputs(&doc, true, window, cx);
        let input = InputRef::Ind(id, IndField::Para(pid));
        let offset = if at_end { input_text(input, &doc).len() } else { 0 };
        self.scroll_into_view = true;
        self.activate(Block::IndParagraph(id, pid), Some((input, offset)), false, window, cx);
    }

    /// Moves indorsement `id` one place up or down the chain and renumbers it.
    fn move_indorsement(&mut self, id: Uuid, up: bool, cx: &mut Context<Self>) {
        self.update_doc(cx, |d| {
            let Some(i) = d.indorsements.iter().position(|x| x.id == id) else { return };
            let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|&j| j < d.indorsements.len()) };
            if let Some(j) = j {
                d.indorsements.swap(i, j);
                renumber_indorsements(d);
            }
        });
    }

    /// Moves an indorsement paragraph one place up or down.
    fn move_ind_paragraph(&mut self, id: Uuid, pid: Uuid, up: bool, cx: &mut Context<Self>) {
        self.update_doc(cx, |d| {
            let Some(ind) = indorsement_mut(d, id) else { return };
            let Some(i) = ind.paragraphs.iter().position(|p| p.id == pid) else { return };
            let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|&j| j < ind.paragraphs.len()) };
            if let Some(j) = j {
                ind.paragraphs.swap(i, j);
            }
        });
    }

    /// Appends a new indorsement (`Nth Ind`) and starts editing its heading.
    pub fn add_indorsement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.update_workspace(cx, |ws| {
            let author = ws.default_author().cloned();
            let kind = DocumentKind::IndorsementMemo;
            let ind = ws.document.add_indorsement("", "");
            ind.signature = Some(author.map_or_else(|| starter_signature(kind), |p| p.to_signature_block(kind)));
            ind.id
        }) else {
            return;
        };
        if let Some(doc) = self.document(cx) {
            self.sync_ind_inputs(&doc, true, window, cx);
        }
        self.scroll_into_view = true;
        self.activate(Block::IndHeading(id), None, false, window, cx);
    }

    fn focus_paragraph(&mut self, target: FocusTarget, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.document(cx) else { return };
        if let Some(p) = doc.paragraphs.get(target.index) {
            let id = p.id;
            self.scroll_into_view = true;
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
            people: ws.cached_people.clone(),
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
        self.sync_ind_inputs(&f.doc, false, window, cx);
        let inputs = self.paragraphs.iter().map(|(_, e, _)| e).chain(self.ind_inputs.iter().map(|(_, e, _)| e));
        for input in inputs {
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
        // AFH 33-337 p. 179: continuation pages always use 1" margins.
        let m = preview::page_margins(&f.rendered, page);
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

    /// Scrolls `canvas-scroll` the minimal amount that keeps the active block (plus a little
    /// context) inside the viewport after keyboard navigation (Enter / Tab / ↑ / ↓).
    fn scroll_active_into_view(&self, f: &Frame, p: &ActivePlacement, cx: &App) {
        let Some(ws) = self.workspace.upgrade() else { return };
        let handle = ws.read(cx).preview.scroll.clone();
        let Some(origin) = self.sheet_origins.borrow().get(p.page).copied() else { return };
        let view = handle.bounds();
        if view.size.height <= px(0.0) {
            return;
        }
        let margin = 48.0;
        let lh = f.rendered.line_height_pt * f.s;
        let top = f32::from(origin.y) + p.top_pt * f.s - CTRL_PX - 12.0;
        let bottom = f32::from(origin.y) + p.bottom_pt * f.s + p.shift_px + lh;
        let (v_top, v_bottom) = (f32::from(view.top()) + margin, f32::from(view.bottom()) - margin);
        let mut offset = handle.offset();
        let dy = if top < v_top {
            v_top - top
        } else if bottom > v_bottom {
            (v_bottom - bottom).max(v_top - top)
        } else {
            return;
        };
        let max = f32::from(handle.max_offset().y);
        offset.y = px((f32::from(offset.y) + dy).clamp(-max.max(0.0), 0.0));
        handle.set_offset(offset);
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
        // Only the page holding the live editor hides the active block's printed lines; the
        // same block continued on another page (split paragraph, overflow list) stays printed.
        let editing_here = |b: Block| active == Some(b) && placement.is_some_and(|p| p.page == page_idx);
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
            if block.is_some_and(editing_here) {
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
            if editing_here(g.block) {
                continue;
            }
            let (x_pt, text) = match g.block {
                Block::Subject if f.doc.subject.trim().is_empty() => {
                    (margins.left_pt + text_width_pt("SUBJECT:  ", size), "Title Case Subject")
                }
                Block::Paragraph(_) | Block::IndParagraph(..)
                    if input_text(g.block.inputs(&f.doc)[0], &f.doc).trim().is_empty() =>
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
            if editing_here(g.block) {
                continue;
            }
            let shift = shift_for(g.y0);
            let pad = 2.0;
            let group: SharedString = format!("blk-{gi}").into();
            let flagged = f.highlight.as_ref().is_some_and(|h| g.block.matches_target(h));
            let block = g.block;
            let (hit_left, hit_w) = hit_span(block, &g, s, frame_w);
            let mut hit = div()
                .id(("blk", gi))
                .group(group.clone())
                .absolute()
                .left(px(hit_left))
                .top(px(g.y0 * s + shift - pad))
                .w(px(hit_w))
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
                        .left(px(GUTTER_PX + g.x0 * s - 5.0 - hit_left))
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
            // Full-width rows reveal their gutter controls on hover; side-by-side blocks
            // (date, signatures) show theirs once active so neighbours never collide.
            if hit_left == 0.0
                && let Some(controls) = self.gutter_controls(block, &f.doc, false, t, cx)
            {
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

        // --- inline lint badges in the right gutter (first occurrence of each block),
        // stacked top-down so pills never overlap ---
        let mut badges: Vec<(Block, Diagnostic, f32)> = geoms
            .iter()
            .filter(|(_, g)| g.page == page_idx)
            .filter(|(_, g)| !geoms.iter().any(|(_, o)| o.block == g.block && o.page < g.page))
            .filter_map(|&(_, g)| {
                let d = block_diagnostic(g.block, &f.diags)?.clone();
                let top = if editing_here(g.block) {
                    placement.map_or(g.y0, |p| p.top_pt) * s
                } else {
                    g.y0 * s + shift_for(g.y0)
                };
                Some((g.block, d, top))
            })
            .collect();
        badges.sort_by(|a, b| a.2.total_cmp(&b.2));
        let tops = stack_badges(badges.iter().map(|b| b.2), CTRL_PX, 4.0);
        for ((block, d, _), top) in badges.into_iter().zip(tops) {
            let color = diag_color(d.severity);
            let open = self.hovered_lint == Some(block);
            frame = frame.child(self.lint_badge(block, d, color, frame_w, top, open, t, cx));
        }

        // --- active inline editor ---
        if let Some(p) = placement.filter(|p| p.page == page_idx) {
            frame = frame.child(self.render_overlay(f, p, frame_w, cx));
            // An indorsement's flush-right date stays printed beside its live heading editor
            // (painted above the editor's focus ring).
            if let Block::IndHeading(_) = p.block {
                for (el, _) in page
                    .elements
                    .iter()
                    .zip(map)
                    .filter(|(e, b)| **b == Some(p.block) && e.kind == ElementKind::Date)
                {
                    frame = frame.child(
                        div()
                            .absolute()
                            .left(px(GUTTER_PX))
                            .top_0()
                            .child(printed_element(el, s, 0.0, t.paper_ink, None)),
                    );
                }
            }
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
                Some(pt) => (COPPERPLATE, pt, true),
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
            .when_some(self.signature_pills(f, p.block, cx), |el, pills| {
                // Contextual pill bar in the blank signing space directly above the signature
                // focus ring. Bottom-padded to bridge into the focus ring (zero dead hover/click
                // gap), and right-aligned for right-side signatures so it never clips off the
                // sheet or viewport edge.
                let right_side = !matches!(p.block, Block::JuniorSignature);
                let mut wrapper = div()
                    .id("sig-pills-wrapper")
                    .absolute()
                    .top(px(-(CTRL_PX + 10.0)))
                    .pb(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if right_side {
                    let right_inset = (GUTTER_PX + (LETTER_WIDTH_PT - x1) * s - 6.0).max(8.0);
                    wrapper = wrapper.right(px(right_inset));
                } else {
                    let left_inset = (GUTTER_PX + x0 * s - 6.0).max(8.0);
                    wrapper = wrapper.left(px(left_inset));
                }
                el.child(wrapper.child(pills))
            })
    }

    /// `[Right/Left Signer] · [Pick Person] · [//SIGNED//] · [+ Add Left Signer | ⇄ Swap L/R] · [Save to People] · [×]`
    /// for the active signature block (primary, dual, or indorsement signer).
    fn signature_pills(&self, f: &Frame, block: Block, cx: &mut Context<Self>) -> Option<Div> {
        let t = f.theme;
        let doc = &f.doc;
        let sig = match block {
            Block::Signature => doc.signature.as_ref(),
            Block::JuniorSignature => doc.dual_signature_left.as_ref(),
            Block::IndSignature(i) => indorsement(doc, i)?.signature.as_ref(),
            _ => return None,
        }?;
        let slot_label = match block {
            Block::Signature => "Right Signer",
            Block::JuniorSignature => "Left Signer",
            Block::IndSignature(_) => "Indorsement Signer",
            _ => return None,
        };
        let pill = |id: &'static str, label: &'static str, on: bool| gutter_button(id, label, on, t).w_auto().px(px(7.0));
        let sep = || div().text_size(px(11.0)).text_color(t.text_muted.opacity(0.6)).child("\u{00b7}");
        let mut items: Vec<gpui::AnyElement> = Vec::new();

        // Clear slot indicator badge
        items.push(
            div()
                .flex_none()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .bg(t.accent.opacity(0.12))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .text_color(t.accent)
                .child(slot_label)
                .into_any_element(),
        );
        items.push(sep().into_any_element());

        // Pick Person
        let pick = pill("sig-pick", "Pick Person", self.person_menu.is_some()).on_click(cx.listener(
            move |this, _, window, cx| match block {
                Block::Signature => this.pick_person(InsertTarget::Signature, window, cx),
                Block::JuniorSignature => this.pick_person(InsertTarget::DualSignature, window, cx),
                Block::IndSignature(i) => {
                    this.person_menu = if this.person_menu == Some(i) { None } else { Some(i) };
                    cx.notify();
                }
                _ => {}
            },
        ));
        items.push(pick.into_any_element());

        // //SIGNED//
        items.push(sep().into_any_element());
        items.push(
            pill("sig-stamp", "//SIGNED//", sig.electronic_signed_stamp)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.update_doc(cx, |d| {
                        let sig = match block {
                            Block::Signature => d.signature.as_mut(),
                            Block::JuniorSignature => d.dual_signature_left.as_mut(),
                            Block::IndSignature(i) => indorsement_mut(d, i).and_then(|x| x.signature.as_mut()),
                            _ => None,
                        };
                        if let Some(s) = sig {
                            s.electronic_signed_stamp = !s.electronic_signed_stamp;
                        }
                    });
                }))
                .into_any_element(),
        );

        // + Add Left Signer / ⇄ Swap L/R (basic memorandum only)
        if matches!(block, Block::Signature | Block::JuniorSignature) {
            items.push(sep().into_any_element());
            let dual = doc.dual_signature_left.is_some();
            let btn = if dual {
                pill("sig-swap", "\u{21c4} Swap L/R", false).on_click(cx.listener(move |this, _, window, cx| {
                    this.update_doc(cx, |d| {
                        if let (Some(a), Some(b)) = (d.signature.as_mut(), d.dual_signature_left.as_mut()) {
                            std::mem::swap(a, b);
                        }
                    });
                    this.force_sync_fields(cx);
                    // Follow the same signer to the other column.
                    let other = if block == Block::Signature { Block::JuniorSignature } else { Block::Signature };
                    this.activate(other, None, false, window, cx);
                }))
            } else {
                pill("sig-dual", "+ Add Left Signer", false)
                    .on_click(cx.listener(|this, _, window, cx| this.insert_block(Block::JuniorSignature, window, cx)))
            };
            items.push(btn.into_any_element());
        }

        // Save to People (primary signer typed by hand)
        if block == Block::Signature && has_unsaved_signature_person(doc, &f.people) {
            items.push(sep().into_any_element());
            items.push(
                pill("sig-save", "Save to People", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.deactivate(cx);
                        let _ = this.workspace.update(cx, |ws, cx| ws.open_save_signature_to_people(window, cx));
                    }))
                    .into_any_element(),
            );
        }

        // × Remove
        items.push(sep().into_any_element());
        items.push(
            pill("sig-del", "\u{00d7}", false)
                .on_click(cx.listener(move |this, _, window, cx| this.remove_block(block, window, cx)))
                .into_any_element(),
        );

        let menu = match block {
            Block::IndSignature(i) if self.person_menu == Some(i) => Some(self.person_menu_list(f, i, cx)),
            _ => None,
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(3.0))
                .px(px(4.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .bg(t.bg_elevated.opacity(0.96))
                .border_1()
                .border_color(t.border_strong())
                .shadow_md()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(items)
                .when_some(menu, |el, menu| el.child(menu)),
        )
    }

    /// Saved people list for an indorsement signer (the people modal only targets the basic
    /// memorandum's signature blocks).
    fn person_menu_list(&self, f: &Frame, ind: Uuid, cx: &mut Context<Self>) -> impl IntoElement {
        let t = f.theme;
        let kind = f.doc.kind;
        let rows: Vec<Stateful<Div>> = f
            .people
            .iter()
            .take(12)
            .enumerate()
            .map(|(n, person)| {
                let person = person.clone();
                let name = person.to_signature_block(kind).name_line;
                div()
                    .id(("ind-person", n))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(4.0))
                    .text_size(px(11.0))
                    .text_color(t.text_primary)
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(move |st| st.bg(t.bg_hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let sig = person.to_signature_block(kind);
                        this.update_doc(cx, |d| {
                            if let Some(x) = indorsement_mut(d, ind) {
                                let stamp = x.signature.as_ref().is_some_and(|s| s.electronic_signed_stamp);
                                x.signature = Some(SignatureBlock { electronic_signed_stamp: stamp, ..sig.clone() });
                            }
                        });
                        this.person_menu = None;
                        if let Some(doc) = this.document(cx) {
                            this.sync_ind_inputs(&doc, true, window, cx);
                        }
                        cx.notify();
                    }))
                    .child(name)
            })
            .collect();
        let empty = rows.is_empty();
        deferred(
            div()
                .absolute()
                .top(px(CTRL_PX + 8.0))
                .left_0()
                .min_w(px(220.0))
                .p(px(4.0))
                .flex()
                .flex_col()
                .rounded(px(6.0))
                .bg(t.bg_elevated)
                .border_1()
                .border_color(t.border)
                .shadow_md()
                .when(empty, |el| {
                    el.child(
                        div()
                            .px(px(8.0))
                            .py(px(4.0))
                            .text_size(px(11.0))
                            .text_color(t.text_muted)
                            .child("No saved people yet"),
                    )
                })
                .children(rows),
        )
        .with_priority(2)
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
            Block::IndHeading(i) => {
                buttons.push(btn("ind-up", "\u{2191}", false).on_click(
                    cx.listener(move |this, _, _, cx| this.move_indorsement(i, true, cx)),
                ));
                buttons.push(btn("ind-down", "\u{2193}", false).on_click(
                    cx.listener(move |this, _, _, cx| this.move_indorsement(i, false, cx)),
                ));
                if indorsement(doc, i).is_some_and(|x| x.signature.is_none()) {
                    buttons.push(gutter_button("ind-sig", "+ Sig", false, t).w_auto().on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.update_doc(cx, |d| {
                                let kind = d.kind;
                                if let Some(x) = indorsement_mut(d, i) {
                                    x.signature = Some(starter_signature(kind));
                                }
                            });
                            this.activate(Block::IndSignature(i), None, true, window, cx);
                        },
                    )));
                }
            }
            Block::IndParagraph(i, pid) => {
                buttons.push(btn("ip-up", "\u{2191}", false).on_click(
                    cx.listener(move |this, _, _, cx| this.move_ind_paragraph(i, pid, true, cx)),
                ));
                buttons.push(btn("ip-down", "\u{2193}", false).on_click(
                    cx.listener(move |this, _, _, cx| this.move_ind_paragraph(i, pid, false, cx)),
                ));
                buttons.push(btn("ip-add", "+", false).on_click(cx.listener(move |this, _, window, cx| {
                    let new_id = this
                        .update_doc(cx, |d| {
                            let x = indorsement_mut(d, i)?;
                            let idx = x.paragraphs.iter().position(|p| p.id == pid)?;
                            let para = mfr_core::Paragraph::new(x.paragraphs[idx].depth, "");
                            let id = para.id;
                            x.paragraphs.insert(idx + 1, para);
                            Some(id)
                        })
                        .flatten();
                    if let Some(new_id) = new_id {
                        this.focus_ind_paragraph(i, new_id, false, window, cx);
                    }
                })));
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
        // Signature blocks carry `× Remove` in their pill bar instead.
        let pill_bar = matches!(block, Block::Signature | Block::JuniorSignature | Block::IndSignature(_));
        if block.removable(doc) && !pill_bar {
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
        open: bool,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let has_fix = d.fix.is_some();
        let message = format!("{}  \u{00b7}  {}", d.message, d.reference);
        div()
            .id(SharedString::from(format!("lint-{block:?}")))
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
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let next = if *hovered {
                    Some(block)
                } else if this.hovered_lint == Some(block) {
                    None
                } else {
                    this.hovered_lint
                };
                if next != this.hovered_lint {
                    this.hovered_lint = next;
                    cx.notify();
                }
            }))
            .when(open, |el| {
                // Explanation flyout, mounted only while the badge is hovered and painted
                // above the sheet and neighbouring badges.
                el.child(
                    deferred(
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
                            .shadow_md()
                            .text_size(px(11.0))
                            .text_color(t.text_primary)
                            .child(message),
                    )
                    .with_priority(1),
                )
            })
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
        let mut chips = chips;
        // Indorsements (AFH 33-337 p. 182) continue Official Memorandums only.
        if !f.doc.kind.omits_from_line() {
            chips.push(
                div()
                    .id("insert-indorsement")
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
                    .child("+ Indorsement")
                    .on_click(cx.listener(|this, _, window, cx| this.add_indorsement(window, cx))),
            );
        }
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

/// Horizontal hit area `(left, width)` in frame pixels for a block's click target. Most blocks
/// own their whole row (so their gutter controls stay reachable), but the date and the side-by-
/// side signature blocks share rows with other blocks: their targets hug their own ink so dual
/// signatures never swallow each other's clicks.
pub fn hit_span(block: Block, g: &BlockGeom, s: f32, frame_w: f32) -> (f32, f32) {
    match block {
        Block::Date | Block::Signature | Block::JuniorSignature | Block::IndSignature(_) => {
            (GUTTER_PX + g.x0 * s - 6.0, (g.x1 - g.x0) * s + 12.0)
        }
        _ => (0.0, frame_w),
    }
}

/// Greedy top-down de-overlap: each badge starts at least `gap` below the previous one.
pub fn stack_badges(tops: impl IntoIterator<Item = f32>, height: f32, gap: f32) -> Vec<f32> {
    let mut prev_bottom = f32::NEG_INFINITY;
    tops.into_iter()
        .map(|top| {
            let top = top.max(prev_bottom + gap);
            prev_bottom = top + height;
            top
        })
        .collect()
}

/// Letterhead face: macOS ships Copperplate (not the Windows "Copperplate Gothic Bold").
pub(crate) const COPPERPLATE: &str = if cfg!(target_os = "macos") { "Copperplate" } else { "Copperplate Gothic Bold" };

/// One printed run of text, absolutely positioned on the sheet.
fn printed_element(el: &RenderedElement, s: f32, shift: f32, ink: Hsla, squiggle: Option<Hsla>) -> Div {
    let lh = line_height_pt(el.font_size_pt) * s;
    let family = match el.font {
        FontFace::TimesRoman => "Times New Roman",
        FontFace::CopperplateGothicBold => COPPERPLATE,
    };
    // The layout measures with font metrics that can differ slightly from the on-screen face,
    // so anchor centered / flush-right runs at their center / right edge, not their left.
    let w = el.width_pt * s;
    let slack = 24.0 + w * 0.1;
    let (left, width) = match el.align {
        TextAlign::Left => (el.x_pt * s, w + 1.0),
        TextAlign::Center => ((el.x_pt * s + w / 2.0) - (w + slack) / 2.0, w + slack),
        TextAlign::Right => ((el.x_pt * s + w) - (w + slack), w + slack),
    };
    let mut node = div()
        .absolute()
        .left(px(left))
        .top(px(el.y_pt * s + shift))
        .w(px(width))
        .flex()
        .when(el.align == TextAlign::Center, |d| d.justify_center())
        .when(el.align == TextAlign::Right, |d| d.justify_end())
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
            let focused = self.any_input_focused(block, &f.doc, window, cx);
            if !block.present(&f.doc) && !matches!(block, Block::Paragraph(_)) && !focused {
                self.active = None;
            } else if focused {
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
        if self.active.is_none() {
            self.person_menu = None;
        }

        let map = element_blocks(&f.rendered, &f.doc);
        let geoms = block_geoms(&f.rendered, &map, &f.doc);
        let placement = self.placement(&f, &geoms, &map, cx);
        let indexed: Vec<(usize, BlockGeom)> = geoms.iter().copied().enumerate().collect();
        if std::mem::take(&mut self.scroll_into_view)
            && let Some(p) = placement.as_ref()
        {
            self.scroll_active_into_view(&f, p, cx);
        }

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
        d.signature = Some(starter_signature(d.kind));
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
        let mut junior = starter_signature(doc.kind);
        junior.name_line = GENERAL.into();
        junior.electronic_signed_stamp = true;
        doc.dual_signature_left = Some(junior);
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let m = r.metrics.margins;
        let size = r.metrics.font_size_pt;
        let right = LETTER_WIDTH_PT - m.right_pt;
        let primary_els = els_for(&r, &map, Block::Signature);
        let junior_els = els_for(&r, &map, Block::JuniorSignature);
        let primary = overlay_rows(Block::Signature, &doc, &primary_els, m.left_pt, right, size);
        let junior = overlay_rows(Block::JuniorSignature, &doc, &junior_els, m.left_pt, right, size);
        let printed_primary_x = primary_els[0].x_pt;
        assert!(primary.iter().all(|r| (r.input_x - printed_primary_x).abs() < 1e-3 && r.right <= right + 1e-3));
        assert!(junior.iter().all(|r| (r.input_x - m.left_pt).abs() < 1e-3));
        let junior_right = junior.iter().map(|r| r.right).fold(0.0, f32::max);
        assert!(
            junior_right + DUAL_SIGNATURE_GUTTER_PT <= printed_primary_x + 1e-3,
            "0.25\" gutter between junior and primary columns"
        );
        // The stamp at the left margin in a dual layout still belongs to the junior signer.
        assert!(junior_els.iter().any(|e| e.kind == ElementKind::SignedStamp));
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

    fn with_indorsement() -> MfrDocument {
        let mut d = official();
        let ind = d.add_indorsement("ORG/SYMBOL2", "ORG/SYMBOL3");
        ind.paragraphs = vec![Paragraph::new(0, "Concur."), Paragraph::new(0, "Forwarded for action.")];
        ind.signature = Some(starter_signature(DocumentKind::IndorsementMemo));
        d
    }

    #[test]
    fn indorsement_elements_never_alias_main_memo_blocks() {
        let doc = with_indorsement();
        let ind = &doc.indorsements[0];
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let main_date = els_for(&r, &map, Block::Date);
        assert_eq!(main_date.len(), 1, "only the memo date maps to Block::Date");
        assert!(els_for(&r, &map, Block::MemoFor).iter().all(|e| !e.text.contains("SYMBOL3")));
        let sig_text: Vec<&str> = els_for(&r, &map, Block::Signature).iter().map(|e| e.text.as_str()).collect();
        assert_eq!(sig_text.len(), 3, "main signature only: {sig_text:?}");
        let head = els_for(&r, &map, Block::IndHeading(ind.id));
        assert!(head.iter().any(|e| e.text.starts_with("1st Ind, ORG/SYMBOL2")));
        assert!(head.iter().any(|e| e.kind == ElementKind::IndorsementHeading && e.text == mfr_core::format_date(ind.date, doc.date_format)));
        assert!(head.iter().any(|e| e.text.contains("ORG/SYMBOL3")));
        for p in &ind.paragraphs {
            let els = els_for(&r, &map, Block::IndParagraph(ind.id, p.id));
            assert!(els.iter().any(|e| p.text.starts_with(&e.text)), "{:?}", p.text);
        }
        assert_eq!(els_for(&r, &map, Block::IndSignature(ind.id)).len(), 3);
        // Main paragraphs keep their own numbering.
        for p in &doc.paragraphs {
            let els = els_for(&r, &map, Block::Paragraph(p.id));
            assert!(els.iter().all(|e| !e.text.contains("Concur")));
        }
        // Reading order walks into the indorsement after the memo.
        let order = input_order(&doc);
        let sig = order.iter().position(|(_, i)| *i == InputRef::Field(Field::SigName)).unwrap();
        let office = order.iter().position(|(_, i)| *i == InputRef::Ind(ind.id, IndField::Office)).unwrap();
        assert!(office > sig);
    }

    #[test]
    fn indorsement_fields_round_trip_and_remove() {
        let mut doc = with_indorsement();
        let id = doc.indorsements[0].id;
        ind_write(&mut doc, id, IndField::Office, "42 ABW/CC");
        assert_eq!(ind_read(&doc, id, IndField::Office), "42 ABW/CC");
        ind_write(&mut doc, id, IndField::SigOrg, "  ");
        assert_eq!(doc.indorsements[0].signature.as_ref().unwrap().organization_line, None);
        let p0 = doc.indorsements[0].paragraphs[0].id;
        assert!(Block::IndParagraph(id, p0).remove(&mut doc));
        assert!(!Block::IndParagraph(id, doc.indorsements[0].paragraphs[0].id).removable(&doc), "keep one");
        doc.add_indorsement("B", "");
        assert!(Block::IndHeading(id).remove(&mut doc));
        assert_eq!(doc.indorsements[0].number, 1, "renumbered after removal");
    }

    #[test]
    fn empty_indorsement_paragraph_gets_a_click_slot() {
        let mut doc = official();
        let ind = doc.add_indorsement("ORG/SYMBOL2", "").clone();
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let geoms = block_geoms(&r, &map, &doc);
        let head = geoms.iter().find(|g| g.block == Block::IndHeading(ind.id)).unwrap();
        let slot = geoms
            .iter()
            .find(|g| g.block == Block::IndParagraph(ind.id, ind.paragraphs[0].id))
            .expect("slot");
        assert!(slot.y0 > head.y0 || slot.page > head.page);
    }

    #[test]
    fn starter_signature_follows_document_format() {
        let mfr = starter_signature(DocumentKind::MfrSeparatePage);
        assert_eq!(mfr.name_line, "FIRST M. LAST");
        assert_eq!(mfr.title_or_office_line, "ORG/SYMBOL");
        assert!(mfr.organization_line.is_none());
        let memo = starter_signature(DocumentKind::OfficialMemo);
        assert!(memo.name_line.ends_with("USAF"));
        assert!(memo.organization_line.is_some(), "3-line block");
        let doc = MfrDocument::new_mfr("x");
        assert!(!Block::Signature.inputs(&doc).contains(&InputRef::Field(Field::SigOrg)));
        assert!(!Block::JuniorSignature.inputs(&doc).contains(&InputRef::Field(Field::DualOrg)));
        assert!(Block::Signature.inputs(&official()).contains(&InputRef::Field(Field::SigOrg)));
    }

    #[test]
    fn dual_signature_hit_targets_do_not_overlap() {
        let mut doc = official();
        doc.dual_signature_left = Some(starter_signature(doc.kind));
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let geoms = block_geoms(&r, &map, &doc);
        let g = |b: Block| *geoms.iter().find(|g| g.block == b).unwrap();
        let (s, frame_w) = (1.2, 900.0);
        let (jl, jw) = hit_span(Block::JuniorSignature, &g(Block::JuniorSignature), s, frame_w);
        let (pl, _) = hit_span(Block::Signature, &g(Block::Signature), s, frame_w);
        assert!(jl + jw <= pl, "junior [{jl}, {}] vs primary {pl}", jl + jw);
        assert_eq!(hit_span(Block::Subject, &g(Block::Subject), s, frame_w), (0.0, frame_w));
    }

    #[test]
    fn lint_badges_stack_without_overlap() {
        let tops = stack_badges([10.0, 12.0, 14.0, 80.0], 18.0, 4.0);
        assert_eq!(tops, vec![10.0, 32.0, 54.0, 80.0]);
    }

    #[test]
    fn note_mfr_headers_match_print() {
        let mut doc = MfrDocument::new_mfr("x");
        doc.set_document_kind(DocumentKind::MfrExplanatoryNote, None);
        let rows = overlay_rows(Block::MemoFor, &doc, &[], 72.0, 540.0, 12.0);
        let label = rows[0].label.as_ref().map(|l| l.0.clone()).unwrap_or_default();
        let value = Field::MemoFor.read(&doc);
        assert_eq!(format!("{label}{value}").trim(), "MEMO FOR RECORD");
        doc.set_document_kind(DocumentKind::MfrCompactNote, None);
        let rows = overlay_rows(Block::MemoFor, &doc, &[], 72.0, 540.0, 12.0);
        assert_eq!(rows[0].label.as_ref().unwrap().0, "MR:  ");
        // `MR:` prints as the note paragraph's label and maps onto that paragraph.
        doc.paragraphs = vec![Paragraph::new(0, "Called the vendor.")];
        let r = layout_document(&doc);
        let map = element_blocks(&r, &doc);
        let els = els_for(&r, &map, Block::Paragraph(doc.paragraphs[0].id));
        assert!(els.iter().any(|e| e.text == "MR:"));
        let row = &overlay_rows(Block::Paragraph(doc.paragraphs[0].id), &doc, &els, 72.0, 540.0, 12.0)[0];
        assert_eq!(row.label.as_ref().unwrap().0, "MR:");
    }

    #[test]
    fn cyclers_wrap() {
        assert_eq!(next_date_format(DateFormat::Civilian), DateFormat::MilitaryLong);
        assert_eq!(next_letterhead_mode(&LetterheadMode::PlainBond), LetterheadMode::ComputerGenerated);
        assert_eq!(offset_for_x("abc", -5.0, 12.0), 0);
        assert_eq!(offset_for_x("abc", 1000.0, 12.0), 3);
    }
}
