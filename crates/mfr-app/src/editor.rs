//! Center pane: keyboard-first structured heading + hierarchical outline editor (AFH 33-337).
//!
//! The pure helpers at the top of this module ([`Field`], outline operations, date parsing,
//! Title Case suggestion) contain all document-mutation logic and are unit-tested without GPUI.
//! [`EditorPane`] wires them to [`TextInput`] entities and writes every change straight into
//! [`WorkspaceView::document`], which stays the single source of truth for preview/lint/export.

use chrono::{Local, NaiveDate, Utc};
use gpui::{
    App, Context, Div, ElementId, Entity, FontWeight, Focusable, SharedString, Stateful,
    Subscription, WeakEntity, Window, div, prelude::*, px,
};
use mfr_core::{
    AttachmentItem, CourtesyCopyItem, DateFormat, DocumentKind, LetterheadMode, MfrDocument,
    OriginAddress, Paragraph, ReferenceItem, SignatureBlock, compute_paragraph_labels,
    to_title_case,
};
use mfr_lint::DiagnosticTarget;
use uuid::Uuid;

use crate::canvas::Block;
use crate::text_input::{InputColors, TextInput, TextInputEvent};
use crate::theme::Theme;
use crate::workspace::WorkspaceView;

// ---------------------------------------------------------------------------
// Pure document helpers
// ---------------------------------------------------------------------------

/// Heading/closing text fields bound to an [`MfrDocument`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    DepartmentLine,
    OrganizationLine,
    Date,
    MemoFor,
    Attention,
    FromOrg,
    FromStreet,
    FromCity,
    Subject,
    References,
    Authority,
    SigName,
    SigTitle,
    SigOrg,
    DualName,
    DualTitle,
    DualOrg,
    Attachments,
    CourtesyCopies,
    Distribution,
}

impl Field {
    pub const ALL: [Field; 20] = [
        Field::DepartmentLine,
        Field::OrganizationLine,
        Field::Date,
        Field::MemoFor,
        Field::Attention,
        Field::FromOrg,
        Field::FromStreet,
        Field::FromCity,
        Field::Subject,
        Field::References,
        Field::Authority,
        Field::SigName,
        Field::SigTitle,
        Field::SigOrg,
        Field::DualName,
        Field::DualTitle,
        Field::DualOrg,
        Field::Attachments,
        Field::CourtesyCopies,
        Field::Distribution,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Field::DepartmentLine => "Department",
            Field::OrganizationLine => "Organization",
            Field::Date => "Date",
            Field::MemoFor => "MEMORANDUM FOR",
            Field::Attention => "ATTENTION:",
            Field::FromOrg => "FROM:",
            Field::FromStreet => "Street",
            Field::FromCity => "City ST  ZIP",
            Field::Subject => "SUBJECT:",
            Field::References => "References",
            Field::Authority => "Authority Line",
            Field::SigName | Field::DualName => "Name",
            Field::SigTitle | Field::DualTitle => "Title / Office",
            Field::SigOrg | Field::DualOrg => "Organization",
            Field::Attachments => "Attachments",
            Field::CourtesyCopies => "cc:",
            Field::Distribution => "DISTRIBUTION:",
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Field::DepartmentLine => "DEPARTMENT OF THE AIR FORCE",
            Field::OrganizationLine => "UNIT NAME (APPROVED ORGANIZATIONAL LETTERHEAD)",
            Field::Date => "type \"today\" or 15 October 2026",
            Field::MemoFor => "ORG/SYMBOL (one per line)",
            Field::Attention => "optional, e.g. MAJ JONES",
            Field::FromOrg => "ORG/SYMBOL",
            Field::FromStreet => "optional (off-installation)",
            Field::FromCity => "Maxwell AFB AL  36112-6430",
            Field::Subject => "Title Case Subject",
            Field::References => "one per line; append (NOTAL) if applicable",
            Field::Authority => "optional, e.g. FOR THE COMMANDER",
            Field::SigName | Field::DualName => "FIRST M. LAST, Rank, USAF",
            Field::SigTitle | Field::DualTitle => "Duty Title or ORG/SYMBOL",
            Field::SigOrg | Field::DualOrg => "optional",
            Field::Attachments => "one per line, in order of mention",
            Field::CourtesyCopies => "one per line, e.g. 20 FW/CC wo/Atch",
            Field::Distribution => "one per line",
        }
    }

    /// Lint header key (`DiagnosticTarget::Header`) this field belongs to.
    pub fn header_key(self) -> Option<&'static str> {
        Some(match self {
            Field::Date => "DATE",
            Field::MemoFor => "MEMORANDUM FOR",
            Field::Attention => "ATTENTION",
            Field::FromOrg | Field::FromStreet | Field::FromCity => "FROM",
            Field::Subject => "SUBJECT",
            Field::References => "REFERENCES",
            Field::CourtesyCopies => "CC",
            Field::Distribution => "DISTRIBUTION",
            _ => return None,
        })
    }

    /// Whether a lint diagnostic target (selected in the diagnostics drawer) points at this field.
    pub fn is_highlighted_by(self, target: Option<&DiagnosticTarget>) -> bool {
        match target {
            Some(DiagnosticTarget::Header(h)) => {
                self.header_key().is_some_and(|k| k.eq_ignore_ascii_case(h))
            }
            Some(DiagnosticTarget::Signature) => matches!(
                self,
                Field::SigName
                    | Field::SigTitle
                    | Field::SigOrg
                    | Field::DualName
                    | Field::DualTitle
                    | Field::DualOrg
            ),
            Some(DiagnosticTarget::Attachment(_)) => self == Field::Attachments,
            _ => false,
        }
    }

    /// Maps a click-to-focus request (canvas block) onto a heading/closing field.
    pub fn for_request(request: Block) -> Option<Field> {
        Some(match request {
            Block::Letterhead => Field::DepartmentLine,
            Block::Date => Field::Date,
            Block::MemoFor => Field::MemoFor,
            Block::Attention => Field::Attention,
            Block::From => Field::FromOrg,
            Block::Subject => Field::Subject,
            Block::References => Field::References,
            Block::Authority => Field::Authority,
            Block::Signature => Field::SigName,
            Block::JuniorSignature => Field::DualName,
            Block::Attachments => Field::Attachments,
            Block::CourtesyCopies => Field::CourtesyCopies,
            Block::Distribution => Field::Distribution,
            Block::Paragraph(_)
            | Block::IndHeading(_)
            | Block::IndParagraph(..)
            | Block::IndSignature(_) => return None,
        })
    }

    pub fn multiline(self) -> bool {
        matches!(
            self,
            Field::MemoFor
                | Field::References
                | Field::Attachments
                | Field::CourtesyCopies
                | Field::Distribution
        )
    }

    /// Current text representation of this field in `doc`.
    pub fn read(self, doc: &MfrDocument) -> String {
        let opt = |o: &Option<String>| o.clone().unwrap_or_default();
        match self {
            Field::DepartmentLine => doc.letterhead.department_line.clone(),
            Field::OrganizationLine => doc.letterhead.organization_line.clone(),
            Field::Date => doc.formatted_date(),
            Field::MemoFor => doc.memorandum_for.join("\n"),
            Field::Attention => opt(&doc.attention),
            Field::FromOrg => doc
                .from
                .as_ref()
                .map(|f| f.org_symbol.clone())
                .unwrap_or_default(),
            Field::FromStreet => doc
                .from
                .as_ref()
                .and_then(|f| f.street_address.clone())
                .unwrap_or_default(),
            Field::FromCity => doc
                .from
                .as_ref()
                .and_then(|f| f.city_state_zip.clone())
                .unwrap_or_default(),
            Field::Subject => doc.subject.clone(),
            Field::References => doc
                .references
                .iter()
                .map(|r| {
                    if r.notal {
                        format!("{} (NOTAL)", r.citation)
                    } else {
                        r.citation.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
            Field::Authority => opt(&doc.authority_line),
            Field::SigName => sig_read(doc.signature.as_ref(), |s| s.name_line.clone()),
            Field::SigTitle => sig_read(doc.signature.as_ref(), |s| s.title_or_office_line.clone()),
            Field::SigOrg => sig_read(doc.signature.as_ref(), |s| opt(&s.organization_line)),
            Field::DualName => sig_read(doc.dual_signature_left.as_ref(), |s| s.name_line.clone()),
            Field::DualTitle => sig_read(doc.dual_signature_left.as_ref(), |s| {
                s.title_or_office_line.clone()
            }),
            Field::DualOrg => {
                sig_read(doc.dual_signature_left.as_ref(), |s| opt(&s.organization_line))
            }
            Field::Attachments => doc
                .attachments
                .iter()
                .map(|a| a.description.clone())
                .collect::<Vec<_>>()
                .join("\n"),
            Field::CourtesyCopies => doc
                .courtesy_copies
                .iter()
                .map(|c| match &c.note {
                    Some(n) if !n.is_empty() => format!("{} {}", c.recipient, n),
                    _ => c.recipient.clone(),
                })
                .collect::<Vec<_>>()
                .join("\n"),
            Field::Distribution => doc.distribution.join("\n"),
        }
    }

    /// Applies user-entered `text` to `doc`.
    pub fn write(self, doc: &mut MfrDocument, text: &str) {
        let non_empty = |s: &str| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        match self {
            Field::DepartmentLine => doc.letterhead.department_line = text.to_string(),
            Field::OrganizationLine => doc.letterhead.organization_line = text.to_string(),
            Field::Date => {
                if let Some(d) = parse_date_input(text, Local::now().date_naive()) {
                    doc.date = d;
                }
            }
            Field::MemoFor => doc.memorandum_for = lines(text),
            Field::Attention => doc.attention = non_empty(text),
            Field::FromOrg => from_mut(doc).org_symbol = text.to_string(),
            Field::FromStreet => from_mut(doc).street_address = non_empty(text),
            Field::FromCity => from_mut(doc).city_state_zip = non_empty(text),
            Field::Subject => doc.subject = text.to_string(),
            Field::References => doc.references = references_from_text(&doc.references, text),
            Field::Authority => doc.authority_line = non_empty(text),
            Field::SigName => sig_mut(&mut doc.signature).name_line = text.to_string(),
            Field::SigTitle => sig_mut(&mut doc.signature).title_or_office_line = text.to_string(),
            Field::SigOrg => sig_mut(&mut doc.signature).organization_line = non_empty(text),
            Field::DualName => sig_mut(&mut doc.dual_signature_left).name_line = text.to_string(),
            Field::DualTitle => {
                sig_mut(&mut doc.dual_signature_left).title_or_office_line = text.to_string()
            }
            Field::DualOrg => {
                sig_mut(&mut doc.dual_signature_left).organization_line = non_empty(text)
            }
            Field::Attachments => {
                doc.attachments = attachments_from_text(&doc.attachments, text);
            }
            Field::CourtesyCopies => {
                doc.courtesy_copies = courtesy_copies_from_text(&doc.courtesy_copies, text);
            }
            Field::Distribution => doc.distribution = lines(text),
        }
    }
}

fn sig_read(sig: Option<&SignatureBlock>, f: impl Fn(&SignatureBlock) -> String) -> String {
    sig.map(f).unwrap_or_default()
}

pub fn empty_signature() -> SignatureBlock {
    SignatureBlock {
        name_line: String::new(),
        title_or_office_line: String::new(),
        organization_line: None,
        electronic_signed_stamp: false,
        person_id: None,
    }
}

fn sig_mut(sig: &mut Option<SignatureBlock>) -> &mut SignatureBlock {
    sig.get_or_insert_with(empty_signature)
}

fn from_mut(doc: &mut MfrDocument) -> &mut OriginAddress {
    doc.from.get_or_insert_with(|| OriginAddress {
        org_symbol: String::new(),
        street_address: None,
        city_state_zip: None,
    })
}

/// Non-empty trimmed lines.
pub fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// Parses one reference per line; a trailing `(NOTAL)` sets the NOTAL flag. Ids are kept by position.
pub fn references_from_text(existing: &[ReferenceItem], text: &str) -> Vec<ReferenceItem> {
    lines(text)
        .into_iter()
        .enumerate()
        .map(|(i, line)| {
            let (citation, notal) = match line.strip_suffix("(NOTAL)") {
                Some(rest) => (rest.trim_end().to_string(), true),
                None => (line, false),
            };
            ReferenceItem {
                id: existing.get(i).map_or_else(Uuid::new_v4, |r| r.id),
                citation,
                notal,
            }
        })
        .collect()
}

/// Parses one attachment description per line, preserving per-item metadata by position.
pub fn attachments_from_text(existing: &[AttachmentItem], text: &str) -> Vec<AttachmentItem> {
    lines(text)
        .into_iter()
        .enumerate()
        .map(|(i, description)| match existing.get(i) {
            Some(prev) => AttachmentItem {
                description,
                ..prev.clone()
            },
            None => AttachmentItem {
                id: Uuid::new_v4(),
                description,
                classification: None,
                copies: None,
                separate_cover: false,
                notal: false,
            },
        })
        .collect()
}

/// Parses one courtesy-copy recipient per line (any note is kept inline in the recipient text).
pub fn courtesy_copies_from_text(
    existing: &[CourtesyCopyItem],
    text: &str,
) -> Vec<CourtesyCopyItem> {
    lines(text)
        .into_iter()
        .enumerate()
        .map(|(i, recipient)| CourtesyCopyItem {
            id: existing.get(i).map_or_else(Uuid::new_v4, |c| c.id),
            recipient,
            note: None,
        })
        .collect()
}

/// Parses a user-entered date. Accepts `today` plus military long/short, civilian, ISO, and US numeric forms.
pub fn parse_date_input(text: &str, today: NaiveDate) -> Option<NaiveDate> {
    let t = text.trim();
    if t.eq_ignore_ascii_case("today") {
        return Some(today);
    }
    // Two-digit-year formats first so `15 Oct 26` is not read as year 0026.
    const FORMATS: &[&str] = &[
        "%d %b %y", "%d %B %y", "%d %B %Y", "%d %b %Y", "%B %d, %Y", "%b %d, %Y", "%B %d %Y",
        "%Y-%m-%d", "%m/%d/%Y",
    ];
    FORMATS.iter().find_map(|f| {
        NaiveDate::parse_from_str(t, f)
            .ok()
            .filter(|d| (1900..=2200).contains(&chrono::Datelike::year(d)))
    })
}

/// Returns the AFH 33-337 Title Case form of `subject` when it differs (whitespace-insensitive).
pub fn title_case_suggestion(subject: &str) -> Option<String> {
    let normalized = subject.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return None;
    }
    let tc = to_title_case(&normalized);
    (tc != normalized).then_some(tc)
}

/// Where to put focus (paragraph index + byte offset) after an outline operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusTarget {
    pub index: usize,
    pub offset: usize,
}

fn floor_boundary(s: &str, offset: usize) -> usize {
    let mut o = offset.min(s.len());
    while o > 0 && !s.is_char_boundary(o) {
        o -= 1;
    }
    o
}

/// `Enter`: an empty subparagraph outdents; otherwise the paragraph is split at `offset`
/// and the tail becomes the next sibling at the same depth.
pub fn enter_paragraph(doc: &mut MfrDocument, idx: usize, offset: usize) -> Option<FocusTarget> {
    let p = doc.paragraphs.get(idx)?;
    if p.text.trim().is_empty() && p.depth > 0 {
        doc.outdent_paragraph(idx);
        return Some(FocusTarget {
            index: idx,
            offset: 0,
        });
    }
    let offset = floor_boundary(&p.text, offset);
    let head = p.text[..offset].trim_end().to_string();
    let tail = p.text[offset..].trim_start().to_string();
    let depth = p.depth;
    doc.paragraphs[idx].text = head;
    let index = doc.insert_paragraph_after(idx, depth, tail);
    Some(FocusTarget { index, offset: 0 })
}

/// `Backspace` at offset 0: deletes an empty paragraph or merges it into the previous one.
pub fn backspace_at_start(doc: &mut MfrDocument, idx: usize) -> Option<FocusTarget> {
    if idx == 0 || idx >= doc.paragraphs.len() {
        return None;
    }
    let cur = std::mem::take(&mut doc.paragraphs[idx].text);
    let prev = &mut doc.paragraphs[idx - 1].text;
    let offset = if cur.is_empty() {
        prev.len()
    } else {
        if !prev.is_empty() && !prev.ends_with(char::is_whitespace) {
            prev.push(' ');
        }
        let o = prev.len();
        prev.push_str(&cur);
        o
    };
    doc.delete_paragraph(idx);
    Some(FocusTarget {
        index: idx - 1,
        offset,
    })
}

/// Word / Google Docs `Backspace` at offset 0 on the paper: a subparagraph first outdents one
/// level (live Tongue & Quill renumbering, caret stays put); a top-level paragraph merges into
/// the previous one (or is deleted when empty).
pub fn backspace_paragraph(doc: &mut MfrDocument, idx: usize) -> Option<FocusTarget> {
    let p = doc.paragraphs.get(idx)?;
    if p.depth > 0 {
        return outdent(doc, idx, 0);
    }
    backspace_at_start(doc, idx)
}

/// `Delete` at end of text: merges the next paragraph into this one.
pub fn delete_at_end(doc: &mut MfrDocument, idx: usize) -> Option<FocusTarget> {
    let len = doc.paragraphs.get(idx)?.text.len();
    backspace_at_start(doc, idx + 1).map(|t| FocusTarget {
        index: t.index,
        offset: len,
    })
}

pub fn indent(doc: &mut MfrDocument, idx: usize, offset: usize) -> Option<FocusTarget> {
    doc.indent_paragraph(idx).then_some(FocusTarget { index: idx, offset })
}

pub fn outdent(doc: &mut MfrDocument, idx: usize, offset: usize) -> Option<FocusTarget> {
    doc.outdent_paragraph(idx)
        .then_some(FocusTarget { index: idx, offset })
}

pub fn move_up(doc: &mut MfrDocument, idx: usize, offset: usize) -> Option<FocusTarget> {
    doc.move_paragraph_up(idx).then(|| FocusTarget {
        index: idx - 1,
        offset,
    })
}

pub fn move_down(doc: &mut MfrDocument, idx: usize, offset: usize) -> Option<FocusTarget> {
    doc.move_paragraph_down(idx).then_some(FocusTarget {
        index: idx + 1,
        offset,
    })
}

/// Appends an empty top-level paragraph.
pub fn append_paragraph(doc: &mut MfrDocument) -> Option<FocusTarget> {
    let last = doc.paragraphs.len().saturating_sub(1);
    let index = doc.insert_paragraph_after(last, 0, "");
    Some(FocusTarget { index, offset: 0 })
}

// ---------------------------------------------------------------------------
// GPUI view
// ---------------------------------------------------------------------------

/// Widest the editor column grows before centering in the pane.
const EDITOR_MAX_W: f32 = 720.0;
const INDENT_PX: f32 = 22.0;
const MAX_STRUCTURAL_HISTORY: usize = 100;

type OutlineOp = fn(&mut MfrDocument, usize, usize) -> Option<FocusTarget>;

pub struct EditorPane {
    workspace: WeakEntity<WorkspaceView>,
    fields: Vec<(Field, Entity<TextInput>)>,
    paragraphs: Vec<(Uuid, Entity<TextInput>, Subscription)>,
    undo_stack: Vec<Vec<Paragraph>>,
    redo_stack: Vec<Vec<Paragraph>>,
    /// Diagnostics-drawer selection mirrored from the workspace on each render.
    highlight: Option<DiagnosticTarget>,
    /// Last preview click-to-focus request already applied.
    applied_focus_request: Option<Block>,
    _subscriptions: Vec<Subscription>,
}

impl EditorPane {
    pub fn new(
        workspace: WeakEntity<WorkspaceView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut fields = Vec::with_capacity(Field::ALL.len());
        let mut subs = Vec::with_capacity(Field::ALL.len());
        for field in Field::ALL {
            let input = cx.new(|cx| {
                TextInput::new("", cx)
                    .placeholder(field.placeholder())
                    .multiline(field.multiline())
            });
            subs.push(cx.subscribe_in(&input, window, move |this, input, ev, window, cx| {
                this.on_field_event(field, input, *ev, window, cx);
            }));
            fields.push((field, input));
        }
        Self {
            workspace,
            fields,
            paragraphs: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            highlight: None,
            applied_focus_request: None,
            _subscriptions: subs,
        }
    }

    fn field_input(&self, field: Field) -> &Entity<TextInput> {
        &self
            .fields
            .iter()
            .find(|(f, _)| *f == field)
            .expect("every Field has an input")
            .1
    }

    fn document(&self, cx: &App) -> Option<MfrDocument> {
        self.workspace
            .upgrade()
            .map(|ws| ws.read(cx).document.clone())
    }

    /// Mutates the workspace document, then recomputes layout + lint.
    fn update_workspace<R>(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut WorkspaceView) -> R,
    ) -> Option<R> {
        self.workspace
            .update(cx, |ws, cx| {
                let r = f(ws);
                ws.document.updated_at = Utc::now();
                ws.recompute();
                cx.notify();
                r
            })
            .ok()
    }

    fn update_doc<R>(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut MfrDocument) -> R,
    ) -> Option<R> {
        self.update_workspace(cx, |ws| f(&mut ws.document))
    }

    /// Pushes document values into every heading input (including a focused one) after a
    /// change that did not originate from typing in that input.
    fn force_sync_fields(&self, cx: &mut Context<Self>) {
        let Some(doc) = self.document(cx) else { return };
        for (field, input) in &self.fields {
            let text = field.read(&doc);
            input.update(cx, |i, cx| i.set_text(text, cx));
        }
    }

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
            TextInputEvent::Enter => window.focus_next(cx),
            _ => {}
        }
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
                            .placeholder("Paragraph text…")
                    });
                    let sub = cx.subscribe_in(&input, window, move |this, input, ev, window, cx| {
                        this.on_paragraph_event(id, input, *ev, window, cx);
                    });
                    (id, input, sub)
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

    fn focus_paragraph(&self, target: FocusTarget, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, input, _)) = self.paragraphs.get(target.index) {
            window.focus(&input.read(cx).focus_handle(cx), cx);
            input.update(cx, |i, cx| i.set_cursor(target.offset, cx));
        }
    }

    /// Applies an outline op with structural undo history, re-syncs inputs, and moves focus.
    fn structural(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        op: impl FnOnce(&mut MfrDocument) -> Option<FocusTarget>,
    ) {
        let Some(before) = self.document(cx).map(|d| d.paragraphs) else {
            return;
        };
        let Some(target) = self.update_doc(cx, op).flatten() else {
            return;
        };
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
        let popped = if redo {
            self.redo_stack.pop()
        } else {
            self.undo_stack.pop()
        };
        let Some(snapshot) = popped else { return };
        let len = snapshot.len();
        let Some(current) = self.update_doc(cx, |d| std::mem::replace(&mut d.paragraphs, snapshot))
        else {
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
        let Some(idx) = doc.paragraphs.iter().position(|p| p.id == id) else {
            return;
        };
        let cursor = input.read(cx).cursor();
        let outline_op: Option<OutlineOp> = match ev {
            TextInputEvent::Changed => {
                let text = input.read(cx).text().to_string();
                self.update_doc(cx, |d| {
                    if let Some(p) = d.paragraphs.get_mut(idx) {
                        p.text = text;
                    }
                });
                None
            }
            TextInputEvent::Enter => Some(enter_paragraph),
            TextInputEvent::Tab => Some(indent),
            TextInputEvent::ShiftTab => Some(outdent),
            TextInputEvent::MoveUp => Some(move_up),
            TextInputEvent::MoveDown => Some(move_down),
            TextInputEvent::BackspaceAtStart => {
                self.structural(window, cx, |d| backspace_at_start(d, idx));
                None
            }
            TextInputEvent::DeleteAtEnd => {
                self.structural(window, cx, |d| delete_at_end(d, idx));
                None
            }
            TextInputEvent::NavigateUp => {
                if idx > 0 {
                    let offset = doc.paragraphs[idx - 1].text.len();
                    self.focus_paragraph(FocusTarget { index: idx - 1, offset }, window, cx);
                }
                None
            }
            TextInputEvent::NavigateDown => {
                if idx + 1 < doc.paragraphs.len() {
                    self.focus_paragraph(FocusTarget { index: idx + 1, offset: 0 }, window, cx);
                }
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
        if let Some(op) = outline_op {
            self.structural(window, cx, |d| op(d, idx, cursor));
        }
    }

    // ----- rendering helpers -----

    fn input_box(
        &self,
        input: &Entity<TextInput>,
        highlighted: bool,
        t: Theme,
        window: &Window,
        cx: &App,
    ) -> Div {
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let border = if focused {
            t.accent
        } else if highlighted {
            t.warning
        } else {
            t.border
        };
        div()
            .flex_1()
            .w_full()
            .min_w_0()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(if highlighted { t.warning.opacity(0.08) } else { t.bg_input })
            .border_1()
            .border_color(border)
            .when(focused, |el| el.bg(t.bg_input))
            .text_sm()
            .text_color(t.text_primary)
            .cursor_text()
            .child(input.clone())
    }

    fn field_row(&self, field: Field, t: Theme, window: &Window, cx: &App) -> Div {
        row(field.label(), t).child(self.input_box(
                self.field_input(field),
                field.is_highlighted_by(self.highlight.as_ref()),
            t,
            window,
            cx,
        ))
    }

    fn render_kind_row(&self, doc: &MfrDocument, t: Theme, cx: &mut Context<Self>) -> Div {
        const KINDS: [(DocumentKind, &str); 6] = [
            (DocumentKind::MfrSeparatePage, "MFR"),
            (DocumentKind::MfrExplanatoryNote, "MFR Note"),
            (DocumentKind::MfrCompactNote, "MR:"),
            (DocumentKind::OfficialMemo, "Official"),
            (DocumentKind::InTurnMemo, "IN TURN"),
            (DocumentKind::IndorsementMemo, "Indorsement"),
        ];
        row("Type", t).child(chips(KINDS.iter().map(|&(kind, label)| {
            chip(("kind", kind as usize), label, doc.kind == kind, t).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.update_workspace(cx, |ws| {
                        let author = ws.cached_people.iter().find(|p| p.is_default_author).cloned();
                        ws.document.set_document_kind_with_roster(kind, author.as_ref(), &ws.cached_people);
                    });
                    this.force_sync_fields(cx);
                },
            ))
        })))
    }

    fn render_letterhead(&self, doc: &MfrDocument, t: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        const MODES: [(LetterheadMode, &str); 3] = [
            (LetterheadMode::ComputerGenerated, "Computer"),
            (LetterheadMode::PrePrintedReserve, "Pre-printed"),
            (LetterheadMode::PlainBond, "Plain bond"),
        ];
        let mode_row = row("Letterhead", t).child(chips(MODES.iter().enumerate().map(
            |(i, (mode, label))| {
                let mode = mode.clone();
                let active = doc.letterhead.mode == mode;
                chip(("lh", i), *label, active, t).on_click(cx.listener(move |this, _, _, cx| {
                    let mode = mode.clone();
                    this.update_doc(cx, |d| d.letterhead.mode = mode);
                }))
            },
        )));
        let show_lines = doc.letterhead.mode == LetterheadMode::ComputerGenerated;
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(mode_row)
            .when(show_lines, |el| {
                el.child(self.field_row(Field::DepartmentLine, t, window, cx))
                    .child(self.field_row(Field::OrganizationLine, t, window, cx))
            })
    }

    fn render_date(&self, doc: &MfrDocument, t: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        const FORMATS: [(DateFormat, &str); 3] = [
            (DateFormat::MilitaryLong, "15 October 2026"),
            (DateFormat::MilitaryShort, "15 Oct 26"),
            (DateFormat::Civilian, "October 15, 2026"),
        ];
        self.field_row(Field::Date, t, window, cx).child(chips(FORMATS.iter().enumerate().map(
            |(i, &(fmt, label))| {
                chip(("datefmt", i), label, doc.date_format == fmt, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.update_doc(cx, |d| d.date_format = fmt);
                        this.force_sync_fields(cx);
                    },
                ))
            },
        )))
    }

    fn render_subject(&self, doc: &MfrDocument, t: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let suggestion = title_case_suggestion(&doc.subject);
        let label = label_line(Field::Subject.label(), t).when_some(suggestion, |el, tc| {
            el.child(
                div()
                    .id("title-case-fix")
                    .flex_none()
                    .px(px(7.))
                    .py(px(1.))
                    .rounded_full()
                    .border_1()
                    .border_color(t.warning.opacity(0.6))
                    .bg(t.warning.opacity(0.08))
                    .text_xs()
                    .text_color(t.warning)
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.warning.opacity(0.18)))
                    .child("Fix: Title Case")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let tc = tc.clone();
                        this.update_doc(cx, |d| d.subject = tc);
                        this.force_sync_fields(cx);
                    })),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(label)
            .child(self.input_box(
                self.field_input(Field::Subject),
                Field::Subject.is_highlighted_by(self.highlight.as_ref()),
                t,
                window,
                cx,
            ))
    }

    fn render_paragraphs(&self, doc: &MfrDocument, t: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let labels = compute_paragraph_labels(&doc.paragraphs);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(
                doc.paragraphs
                    .iter()
                    .zip(labels)
                    .zip(self.paragraphs.iter())
                    .map(|((p, label), (_, input, _))| {
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .pl(px(p.depth as f32 * INDENT_PX))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(26.))
                                    .pt(px(7.))
                                    .text_right()
                                    .text_sm()
                                    .text_color(t.accent)
                                    .when(label.underlined, |el| el.underline())
                                    .child(if label.text.is_empty() {
                                        "¶".to_string()
                                    } else {
                                        label.text
                                    }),
                            )
                            .child(self.input_box(
                                input,
                                matches!(
                                    &self.highlight,
                                    Some(DiagnosticTarget::Paragraph(id)) if *id == p.id
                                ),
                                t,
                                window,
                                cx,
                            ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_1()
                    .child(
                        chip("add-paragraph", "+ Paragraph", false, t).on_click(cx.listener(
                            |this, _, window, cx| this.structural(window, cx, append_paragraph),
                        )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_muted.opacity(0.8))
                            .child("Enter new · Tab indent · ⇧Tab outdent · ⌥↑↓ move · ⌫ merge"),
                    ),
            )
    }

    fn render_signatures(&self, doc: &MfrDocument, t: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let has_sig = doc.signature.is_some();
        let has_dual = doc.dual_signature_left.is_some();
        let stamped = doc
            .signature
            .as_ref()
            .is_some_and(|s| s.electronic_signed_stamp);
        let dual_stamped = doc
            .dual_signature_left
            .as_ref()
            .is_some_and(|s| s.electronic_signed_stamp);
        let controls = chips([
            chip("sig-toggle", if has_sig { "Remove signature" } else { "+ Signature" }, false, t)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.update_workspace(cx, |ws| {
                        ws.document.signature = if has_sig {
                            None
                        } else {
                            Some(
                                ws.cached_people
                                    .iter()
                                    .find(|p| p.is_default_author)
                                    .map(|p| p.to_signature_block(ws.document.kind))
                                    .unwrap_or_else(empty_signature),
                            )
                        };
                    });
                    this.force_sync_fields(cx);
                })),
            chip("sig-stamp", "//SIGNED//", stamped, t).on_click(cx.listener(|this, _, _, cx| {
                this.update_doc(cx, |d| {
                    let s = sig_mut(&mut d.signature);
                    s.electronic_signed_stamp = !s.electronic_signed_stamp;
                });
                this.force_sync_fields(cx);
            })),
            chip("dual-toggle", if has_dual { "Remove dual signer" } else { "+ Dual signer" }, false, t)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.update_doc(cx, |d| {
                        d.dual_signature_left = if has_dual { None } else { Some(empty_signature()) };
                    });
                    this.force_sync_fields(cx);
                })),
        ])
        .when(has_dual, |el| {
            el.child(
                chip("dual-swap", "Swap Left ↔ Right", false, t).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.update_doc(cx, |d| {
                            crate::modals::people::swap_dual_signatures(d);
                        });
                        this.force_sync_fields(cx);
                    },
                )),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(row("Signature", t).child(controls))
            .when(has_sig, |el| {
                el.child(self.field_row(Field::SigName, t, window, cx))
                    .child(self.field_row(Field::SigTitle, t, window, cx))
                    .child(self.field_row(Field::SigOrg, t, window, cx))
            })
            .when(has_dual, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(sub_header("Junior signer (left margin)", t))
                        .child(
                            chip("dual-sig-stamp", "//SIGNED//", dual_stamped, t).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.update_doc(cx, |d| {
                                        let s = sig_mut(&mut d.dual_signature_left);
                                        s.electronic_signed_stamp = !s.electronic_signed_stamp;
                                    });
                                    this.force_sync_fields(cx);
                                }),
                            ),
                        ),
                )
                .child(self.field_row(Field::DualName, t, window, cx))
                .child(self.field_row(Field::DualTitle, t, window, cx))
                .child(self.field_row(Field::DualOrg, t, window, cx))
            })
    }
}

/// Field caption row (label on the left, optional trailing action on the right).
fn label_line(text: &'static str, t: Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_muted)
                .child(text),
        )
}

/// A form row: caption stacked above its control(s).
fn row(label: &'static str, t: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(label_line(label, t))
}

fn sub_header(text: &'static str, t: Theme) -> Div {
    div()
        .pt_2()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text_muted)
        .child(text)
}

fn section(title: &'static str, t: Theme) -> Div {
    div()
        .px_4()
        .pt_3()
        .pb_4()
        .rounded(px(10.))
        .bg(t.bg_elevated)
        .border_1()
        .border_color(t.border)
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_primary)
                .child(title),
        )
}

fn chips(items: impl IntoIterator<Item = Stateful<Div>>) -> Div {
    div().flex().flex_wrap().gap(px(6.)).children(items)
}

fn chip(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool, t: Theme) -> Stateful<Div> {
    div()
        .id(id.into())
        .h(px(24.))
        .px(px(9.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(if active { t.accent.opacity(0.7) } else { t.border })
        .bg(if active { t.accent.opacity(0.12) } else { t.bg_input })
        .text_xs()
        .whitespace_nowrap()
        .text_color(if active { t.accent } else { t.text_primary })
        .cursor_pointer()
        .hover(move |s| s.bg(t.bg_hover))
        .child(label.into())
}

impl Render for EditorPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(ws) = self.workspace.upgrade() else {
            return div().id("editor-scroll");
        };
        let (doc, t, focus_request) = {
            let ws = ws.read(cx);
            self.highlight = ws.highlighted_target.clone();
            (ws.document.clone(), ws.theme, ws.focused_field)
        };

        // Reflect external document changes (templates, people, modals) into unfocused inputs.
        self.sync_paragraphs(&doc, false, window, cx);

        // Click-to-focus requests (palette, diagnostics) while the field panel is open.
        if focus_request != self.applied_focus_request {
            self.applied_focus_request = focus_request;
            match focus_request {
                Some(Block::Paragraph(id)) => {
                    if let Some(index) = doc.paragraphs.iter().position(|p| p.id == id) {
                        let offset = doc.paragraphs[index].text.len();
                        self.focus_paragraph(FocusTarget { index, offset }, window, cx);
                    }
                }
                Some(req) => {
                    if let Some(field) = Field::for_request(req) {
                        let handle = self.field_input(field).read(cx).focus_handle(cx);
                        window.focus(&handle, cx);
                    }
                }
                None => {}
            }
        }
        let colors = InputColors {
            placeholder: t.text_muted.opacity(0.6),
            cursor: t.accent,
            selection: t.accent.opacity(0.28),
        };
        for (field, input) in &self.fields {
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            let text = (!focused).then(|| field.read(&doc));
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

        let is_mfr = doc.kind.omits_from_line();

        let heading = section("Heading", t)
            .child(self.render_kind_row(&doc, t, cx))
            .child(self.render_letterhead(&doc, t, window, cx))
            .child(self.render_date(&doc, t, window, cx))
            .child(self.field_row(Field::MemoFor, t, window, cx))
            .when(!is_mfr, |el| {
                el.child(self.field_row(Field::Attention, t, window, cx))
                    .child(self.field_row(Field::FromOrg, t, window, cx))
                    .child(self.field_row(Field::FromStreet, t, window, cx))
                    .child(self.field_row(Field::FromCity, t, window, cx))
            })
            .child(self.render_subject(&doc, t, window, cx))
            .child(self.field_row(Field::References, t, window, cx));

        let body = section("Body", t)
            .child(self.render_paragraphs(&doc, t, window, cx));

        let closing = section("Closing", t)
            .when(!is_mfr, |el| el.child(self.field_row(Field::Authority, t, window, cx)))
            .child(self.render_signatures(&doc, t, window, cx))
            .child(self.field_row(Field::Attachments, t, window, cx))
            .child(self.field_row(Field::CourtesyCopies, t, window, cx))
            .child(self.field_row(Field::Distribution, t, window, cx));

        div()
            .id("editor-scroll")
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .bg(t.bg_app)
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .max_w(px(EDITOR_MAX_W))
                    .mx_auto()
                    .px_5()
                    .py_5()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(heading)
                    .child(body)
                    .child(closing),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_with(paras: &[(u8, &str)]) -> MfrDocument {
        let mut d = MfrDocument::new_mfr("Test");
        d.paragraphs = paras.iter().map(|&(depth, t)| Paragraph::new(depth, t)).collect();
        d
    }

    fn shape(d: &MfrDocument) -> Vec<(u8, &str)> {
        d.paragraphs.iter().map(|p| (p.depth, p.text.as_str())).collect()
    }

    #[test]
    fn enter_splits_at_cursor_into_sibling() {
        let mut d = doc_with(&[(0, "Intro"), (1, "Hello world")]);
        let t = enter_paragraph(&mut d, 1, 5).unwrap();
        assert_eq!(shape(&d), vec![(0, "Intro"), (1, "Hello"), (1, "world")]);
        assert_eq!(t, FocusTarget { index: 2, offset: 0 });
    }

    #[test]
    fn enter_on_empty_subparagraph_outdents() {
        let mut d = doc_with(&[(0, "One"), (1, "")]);
        let t = enter_paragraph(&mut d, 1, 0).unwrap();
        assert_eq!(shape(&d), vec![(0, "One"), (0, "")]);
        assert_eq!(t.index, 1);
    }

    #[test]
    fn enter_on_empty_top_level_adds_sibling() {
        let mut d = doc_with(&[(0, "")]);
        enter_paragraph(&mut d, 0, 0).unwrap();
        assert_eq!(d.paragraphs.len(), 2);
    }

    #[test]
    fn enter_respects_utf8_boundaries() {
        let mut d = doc_with(&[(0, "é1")]);
        enter_paragraph(&mut d, 0, 1).unwrap();
        assert_eq!(shape(&d), vec![(0, ""), (0, "é1")]);
    }

    #[test]
    fn backspace_merges_into_previous() {
        let mut d = doc_with(&[(0, "First"), (1, "second")]);
        let t = backspace_at_start(&mut d, 1).unwrap();
        assert_eq!(shape(&d), vec![(0, "First second")]);
        assert_eq!(t, FocusTarget { index: 0, offset: 6 });
    }

    #[test]
    fn backspace_deletes_empty_and_normalizes_children() {
        let mut d = doc_with(&[(0, "A"), (1, ""), (2, "deep")]);
        let t = backspace_at_start(&mut d, 1).unwrap();
        assert_eq!(shape(&d), vec![(0, "A"), (1, "deep")]);
        assert_eq!(t, FocusTarget { index: 0, offset: 1 });
        assert!(backspace_at_start(&mut d, 0).is_none());
    }

    #[test]
    fn backspace_outdents_subparagraph_before_merging() {
        let mut d = doc_with(&[(0, "One"), (1, "sub")]);
        let t = backspace_paragraph(&mut d, 1).unwrap();
        assert_eq!(shape(&d), vec![(0, "One"), (0, "sub")]);
        assert_eq!(t, FocusTarget { index: 1, offset: 0 });
        let t = backspace_paragraph(&mut d, 1).unwrap();
        assert_eq!(shape(&d), vec![(0, "One sub")]);
        assert_eq!(t, FocusTarget { index: 0, offset: 4 });
        assert!(backspace_paragraph(&mut d, 0).is_none());
    }

    #[test]
    fn delete_at_end_merges_next() {
        let mut d = doc_with(&[(0, "A"), (0, "B")]);
        let t = delete_at_end(&mut d, 0).unwrap();
        assert_eq!(shape(&d), vec![(0, "A B")]);
        assert_eq!(t, FocusTarget { index: 0, offset: 1 });
        assert!(delete_at_end(&mut d, 0).is_none());
    }

    #[test]
    fn tab_indent_and_outdent_renumber_live() {
        let mut d = doc_with(&[(0, "A"), (0, "B"), (0, "C")]);
        assert!(indent(&mut d, 1, 0).is_some());
        assert!(indent(&mut d, 1, 0).is_none(), "cannot exceed prev depth + 1");
        assert!(indent(&mut d, 0, 0).is_none(), "first paragraph stays at depth 0");
        let labels: Vec<_> = compute_paragraph_labels(&d.paragraphs)
            .into_iter()
            .map(|l| l.text)
            .collect();
        assert_eq!(labels, vec!["1.", "a.", "2."]);
        assert!(outdent(&mut d, 1, 0).is_some());
        assert_eq!(shape(&d), vec![(0, "A"), (0, "B"), (0, "C")]);
    }

    #[test]
    fn move_paragraphs() {
        let mut d = doc_with(&[(0, "A"), (0, "B")]);
        assert_eq!(move_down(&mut d, 0, 0).unwrap().index, 1);
        assert_eq!(shape(&d), vec![(0, "B"), (0, "A")]);
        assert_eq!(move_up(&mut d, 1, 0).unwrap().index, 0);
        assert!(move_up(&mut d, 0, 0).is_none());
    }

    #[test]
    fn today_and_military_dates_parse() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        assert_eq!(parse_date_input(" Today ", today), Some(today));
        let d = NaiveDate::from_ymd_opt(2026, 10, 15).unwrap();
        for s in [
            "15 October 2026",
            "15 Oct 26",
            "15 Oct 2026",
            "October 15, 2026",
            "2026-10-15",
            "10/15/2026",
        ] {
            assert_eq!(parse_date_input(s, today), Some(d), "{s}");
        }
        assert_eq!(parse_date_input("15 Oc", today), None);
    }

    #[test]
    fn title_case_pill_only_when_needed() {
        assert_eq!(
            title_case_suggestion("request for leave approval"),
            Some("Request for Leave Approval".to_string())
        );
        assert_eq!(title_case_suggestion("Request for Leave Approval "), None);
        assert_eq!(title_case_suggestion("   "), None);
    }

    #[test]
    fn diagnostics_highlight_mapping() {
        let subj = DiagnosticTarget::Header("SUBJECT");
        assert!(Field::Subject.is_highlighted_by(Some(&subj)));
        assert!(!Field::Date.is_highlighted_by(Some(&subj)));
        let from = DiagnosticTarget::Header("FROM");
        assert!(Field::FromCity.is_highlighted_by(Some(&from)));
        assert!(Field::SigTitle.is_highlighted_by(Some(&DiagnosticTarget::Signature)));
        assert!(!Field::Subject.is_highlighted_by(None));
        assert_eq!(Field::for_request(Block::From), Some(Field::FromOrg));
        assert_eq!(Field::for_request(Block::Paragraph(Uuid::nil())), None);
    }

    #[test]
    fn field_round_trips() {
        let mut d = MfrDocument::new_mfr("x");
        Field::MemoFor.write(&mut d, "AF/A1\n\n  AF/A2  \n");
        assert_eq!(d.memorandum_for, vec!["AF/A1", "AF/A2"]);
        assert_eq!(Field::MemoFor.read(&d), "AF/A1\nAF/A2");

        Field::Attention.write(&mut d, "  ");
        assert_eq!(d.attention, None);

        Field::References.write(&mut d, "AFI 33-360\nAFMAN 33-326 (NOTAL)");
        assert!(!d.references[0].notal);
        assert!(d.references[1].notal);
        assert_eq!(d.references[1].citation, "AFMAN 33-326");
        let first_id = d.references[0].id;
        Field::References.write(&mut d, "AFI 33-360, 1 Dec 2020\nAFMAN 33-326 (NOTAL)");
        assert_eq!(d.references[0].id, first_id, "ids preserved by position");
        assert_eq!(Field::References.read(&d), "AFI 33-360, 1 Dec 2020\nAFMAN 33-326 (NOTAL)");

        Field::SigName.write(&mut d, "JOHN Q. PUBLIC");
        assert_eq!(d.signature.as_ref().unwrap().name_line, "JOHN Q. PUBLIC");

        Field::FromCity.write(&mut d, "Maxwell AFB AL  36112-6430");
        assert_eq!(
            d.from.as_ref().unwrap().city_state_zip.as_deref(),
            Some("Maxwell AFB AL  36112-6430")
        );

        Field::Attachments.write(&mut d, "Meeting Minutes\nRoster");
        assert_eq!(d.attachments.len(), 2);
        Field::CourtesyCopies.write(&mut d, "20 FW/CC wo/Atch");
        assert_eq!(Field::CourtesyCopies.read(&d), "20 FW/CC wo/Atch");

        Field::Date.write(&mut d, "15 Oct 26");
        assert_eq!(d.date, NaiveDate::from_ymd_opt(2026, 10, 15).unwrap());
        Field::Date.write(&mut d, "garbage");
        assert_eq!(d.date, NaiveDate::from_ymd_opt(2026, 10, 15).unwrap());
    }
}
