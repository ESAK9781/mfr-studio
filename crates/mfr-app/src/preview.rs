//! Live US Letter preview pane (Tasker 12).
//!
//! Renders [`mfr_layout::RenderedDocument`] — the exact geometry the PDF exporter uses — as
//! scrollable, zoomable letter sheets. Every element is absolutely positioned in typographic
//! points scaled to pixels, so preview == print.

use gpui::{
    Context, ElementId, Hsla, MouseButton, ScrollHandle, SharedString, Window, actions, div,
    prelude::*, px, relative,
};
use mfr_layout::{
    ElementKind, INCH_PT, LETTER_HEIGHT_PT, LETTER_WIDTH_PT, RenderedDocument, RenderedPage,
    SIGNATURE_X_PT, continuation_text_top,
};

use crate::theme::Theme;
use crate::workspace::WorkspaceView;

actions!(preview, [ZoomIn, ZoomOut, ZoomFit, ToggleGuides]);

/// Preview pane width as a fraction of the window width (SPEC §6: 45%).
pub const PANE_WIDTH_FRACTION: f32 = 0.45;
/// Padding around the sheets inside the pane, in pixels (per side).
const PANE_PAD_PX: f32 = 20.0;
/// Pixels per typographic point at 100% zoom (CSS inch: 96 px / 72 pt).
const PX_PER_PT_100: f32 = 96.0 / 72.0;
/// Percent zoom presets cycled by `Cmd/Ctrl +` / `Cmd/Ctrl -`.
const ZOOM_STEPS: [u16; 7] = [50, 75, 100, 125, 150, 200, 300];
/// Presets exposed as toolbar buttons (besides Fit).
const ZOOM_BUTTONS: [u16; 3] = [75, 100, 125];
const SHEET_GAP_PX: f32 = 16.0;

/// Zoom level of the preview.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Zoom {
    /// Whole page width fits the pane.
    Fit,
    /// Fixed percentage of true (96 dpi) size.
    Percent(u16),
}

/// The editor field a preview click should focus (consumed by the structured editor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorField {
    Letterhead,
    Date,
    MemorandumFor,
    Attention,
    From,
    Subject,
    References,
    /// Body paragraph by 0-based index into `MfrDocument::paragraphs`.
    Paragraph(usize),
    Signature,
    JuniorSignature,
    Attachments,
    CourtesyCopies,
    Distribution,
    FileDesignator,
}

impl EditorField {
    pub fn label(self) -> String {
        match self {
            Self::Letterhead => "LETTERHEAD".into(),
            Self::Date => "DATE".into(),
            Self::MemorandumFor => "MEMORANDUM FOR".into(),
            Self::Attention => "ATTENTION".into(),
            Self::From => "FROM".into(),
            Self::Subject => "SUBJECT".into(),
            Self::References => "REFERENCES".into(),
            Self::Paragraph(i) => format!("PARAGRAPH {}", i + 1),
            Self::Signature => "SIGNATURE BLOCK".into(),
            Self::JuniorSignature => "JUNIOR SIGNATURE BLOCK".into(),
            Self::Attachments => "ATTACHMENTS".into(),
            Self::CourtesyCopies => "CC".into(),
            Self::Distribution => "DISTRIBUTION".into(),
            Self::FileDesignator => "FILE DESIGNATOR".into(),
        }
    }
}

/// Maps a laid-out element to the editor field it came from. `paragraph` is the 0-based
/// paragraph index the element belongs to (only used for paragraph elements).
/// Page numbers have no editor field.
pub fn field_for_element(kind: ElementKind, paragraph: usize) -> Option<EditorField> {
    Some(match kind {
        ElementKind::LetterheadDepartment | ElementKind::LetterheadOrganization => {
            EditorField::Letterhead
        }
        ElementKind::Date => EditorField::Date,
        ElementKind::MemorandumFor => EditorField::MemorandumFor,
        ElementKind::Attention => EditorField::Attention,
        ElementKind::From => EditorField::From,
        ElementKind::Subject => EditorField::Subject,
        ElementKind::References => EditorField::References,
        ElementKind::ParagraphLabel | ElementKind::ParagraphText => {
            EditorField::Paragraph(paragraph)
        }
        ElementKind::AuthorityLine | ElementKind::SignedStamp | ElementKind::SignatureBlock => {
            EditorField::Signature
        }
        ElementKind::JuniorSignatureBlock => EditorField::JuniorSignature,
        ElementKind::Attachments => EditorField::Attachments,
        ElementKind::CourtesyCopies => EditorField::CourtesyCopies,
        ElementKind::Distribution => EditorField::Distribution,
        ElementKind::FileDesignator => EditorField::FileDesignator,
        ElementKind::PageNumber => return None,
    })
}

/// Preview state owned by the workspace.
pub struct PreviewState {
    pub zoom: Zoom,
    pub show_guides: bool,
    pub scroll: ScrollHandle,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            zoom: Zoom::Fit,
            show_guides: false,
            scroll: ScrollHandle::new(),
        }
    }
}

impl PreviewState {
    /// Effective scale in pixels per typographic point.
    pub fn px_per_pt(&self, pane_px: f32) -> f32 {
        match self.zoom {
            Zoom::Fit => fit_px_per_pt(pane_px),
            Zoom::Percent(p) => f32::from(p) / 100.0 * PX_PER_PT_100,
        }
    }

    /// Effective zoom as a whole percent of true size.
    pub fn effective_percent(&self, pane_px: f32) -> u16 {
        (self.px_per_pt(pane_px) / PX_PER_PT_100 * 100.0).round() as u16
    }

    pub fn zoom_in(&mut self, pane_px: f32) {
        let cur = self.effective_percent(pane_px);
        self.zoom = Zoom::Percent(next_step(cur, true));
    }

    pub fn zoom_out(&mut self, pane_px: f32) {
        let cur = self.effective_percent(pane_px);
        self.zoom = Zoom::Percent(next_step(cur, false));
    }
}

/// Scale (px/pt) at which a letter sheet exactly fills the pane's content width.
pub fn fit_px_per_pt(pane_px: f32) -> f32 {
    ((pane_px - 2.0 * PANE_PAD_PX) / LETTER_WIDTH_PT).max(0.05)
}

/// Next preset strictly above (`up`) or below the current percent; clamps at the ends.
pub fn next_step(current: u16, up: bool) -> u16 {
    if up {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|&s| s > current)
            .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&s| s < current)
            .unwrap_or(ZOOM_STEPS[0])
    }
}

/// Pane width in pixels for a given window width.
pub fn pane_width_px(window: &Window) -> f32 {
    f32::from(window.viewport_size().width) * PANE_WIDTH_FRACTION
}

/// Paragraph index for each element of a page, given the running label count so far.
/// Returns the per-element indices and the updated count of labels seen.
/// A single unlabeled paragraph yields index 0 throughout.
fn paragraph_indices(page: &RenderedPage, mut labels_seen: usize) -> (Vec<usize>, usize) {
    let mut out = Vec::with_capacity(page.elements.len());
    for el in &page.elements {
        if el.kind == ElementKind::ParagraphLabel {
            labels_seen += 1;
        }
        out.push(labels_seen.saturating_sub(1));
    }
    (out, labels_seen)
}

fn guide_line_color(t: &Theme) -> Hsla {
    t.accent.opacity(0.55)
}

/// Renders the whole preview pane (toolbar + scrollable sheets).
pub fn render_preview(
    ws: &WorkspaceView,
    window: &Window,
    cx: &mut Context<WorkspaceView>,
) -> impl IntoElement {
    let t = ws.theme;
    let pane_px = pane_width_px(window);
    let state = &ws.preview;
    let s = state.px_per_pt(pane_px);
    let pct = state.effective_percent(pane_px);
    let rendered = &ws.rendered;

    let mut labels_seen = 0usize;
    let mut sheets = Vec::with_capacity(rendered.pages.len());
    for page in &rendered.pages {
        let (indices, seen) = paragraph_indices(page, labels_seen);
        labels_seen = seen;
        sheets.push(render_sheet(ws, rendered, page, &indices, s, cx));
    }

    div()
        .w(relative(PANE_WIDTH_FRACTION))
        .min_w(px(280.0))
        .h_full()
        .bg(t.bg_panel)
        .border_l_1()
        .border_color(t.border)
        .flex()
        .flex_col()
        .child(render_toolbar(ws, pct, cx))
        .child(
            div()
                .id("preview-scroll")
                .flex_1()
                .w_full()
                .overflow_scroll()
                .track_scroll(&state.scroll)
                .child(
                    div()
                        .mx_auto()
                        .py(px(PANE_PAD_PX))
                        .px(px(PANE_PAD_PX))
                        .flex()
                        .flex_col()
                        .gap(px(SHEET_GAP_PX))
                        .children(sheets),
                ),
        )
}

fn render_toolbar(
    ws: &WorkspaceView,
    pct: u16,
    cx: &mut Context<WorkspaceView>,
) -> gpui::AnyElement {
    let t = ws.theme;
    let zoom = ws.preview.zoom;
    let guides = ws.preview.show_guides;

    let chip = move |id: SharedString, label: String, active: bool| {
        div()
            .id(ElementId::Name(id))
            .px_2()
            .py(px(2.0))
            .rounded_sm()
            .text_xs()
            .text_color(if active { t.accent } else { t.text_muted })
            .when(active, |el| el.bg(t.bg_elevated))
            .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
            .cursor_pointer()
            .child(label)
    };

    div()
        .h(px(32.0))
        .w_full()
        .px_2()
        .bg(t.bg_panel)
        .border_b_1()
        .border_color(t.border)
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    chip("zoom-fit".into(), "Fit".into(), zoom == Zoom::Fit).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.preview.zoom = Zoom::Fit;
                            cx.notify();
                        }),
                    ),
                )
                .children(ZOOM_BUTTONS.into_iter().map(|p| {
                    chip(
                        format!("zoom-{p}").into(),
                        format!("{p}%"),
                        zoom == Zoom::Percent(p),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.preview.zoom = Zoom::Percent(p);
                        cx.notify();
                    }))
                }))
                .child(
                    div()
                        .pl_2()
                        .text_xs()
                        .text_color(t.text_muted)
                        .child(format!("{pct}%")),
                )
                .when_some(ws.focused_field, |el, f| {
                    el.child(
                        div()
                            .pl_2()
                            .text_xs()
                            .text_color(t.accent)
                            .child(format!("→ {}", f.label())),
                    )
                }),
        )
        .child(
            chip("toggle-guides".into(), "Guides".into(), guides).on_click(cx.listener(
                |this, _, _, cx| {
                    this.preview.show_guides = !this.preview.show_guides;
                    cx.notify();
                },
            )),
        )
        .into_any_element()
}

fn render_sheet(
    ws: &WorkspaceView,
    doc: &RenderedDocument,
    page: &RenderedPage,
    indices: &[usize],
    s: f32,
    cx: &mut Context<WorkspaceView>,
) -> gpui::AnyElement {
    let t = ws.theme;
    let guides = ws.preview.show_guides;
    let w = px(page.width_pt.max(LETTER_WIDTH_PT) * s);
    let h = px(page.height_pt.max(LETTER_HEIGHT_PT) * s);
    let page_idx = page.index;
    let focused = ws.focused_field;
    let lh_px = doc.line_height_pt * s;

    let mut sheet = div()
        .id(ElementId::Name(format!("sheet-{page_idx}").into()))
        .relative()
        .flex_none()
        .w(w)
        .h(h)
        .bg(t.paper_bg)
        .text_color(t.paper_ink)
        .border_1()
        .border_color(t.border)
        .overflow_hidden();

    if let Some(seal) = page.seal {
        sheet = sheet.child(
            div()
                .absolute()
                .left(px(seal.x_pt * s))
                .top(px(seal.y_pt * s))
                .w(px(seal.width_pt * s))
                .h(px(seal.height_pt * s))
                .rounded_full()
                .border_1()
                .border_color(t.paper_ink.opacity(0.3)),
        );
    }

    for (i, el) in page.elements.iter().enumerate() {
        let field = field_for_element(el.kind, indices[i]);
        let is_focused = field.is_some() && field == focused;
        let family = match el.font {
            mfr_layout::FontFace::TimesRoman => "Times New Roman",
            mfr_layout::FontFace::CopperplateGothicBold => "Copperplate Gothic Bold",
        };
        let ink = t.paper_ink;
        let accent = t.accent;
        let mut node = div()
            .id(ElementId::Name(format!("el-{page_idx}-{i}").into()))
            .absolute()
            .left(px(el.x_pt * s))
            .top(px(el.y_pt * s))
            .w(px(el.width_pt * s + 1.0))
            .h(px(lh_px))
            .font_family(family)
            .text_size(px(el.font_size_pt * s))
            .line_height(px(lh_px))
            .whitespace_nowrap()
            .text_color(ink)
            .child(el.text.clone());
        if matches!(el.font, mfr_layout::FontFace::CopperplateGothicBold) {
            node = node.font_weight(gpui::FontWeight::BOLD);
        }
        if el.underline {
            node = node.underline();
        }
        if is_focused {
            node = node.bg(accent.opacity(0.18));
        }
        if let Some(field) = field {
            node = node
                .cursor_pointer()
                .hover(move |st| st.bg(accent.opacity(0.12)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.focus_editor_field(field, cx);
                }));
        }
        sheet = sheet.child(node);
    }

    if guides {
        sheet = sheet.children(render_guides(&t, doc, page, s));
    }

    // Swallow right-clicks so they never bubble into text selection later.
    sheet
        .on_mouse_down(MouseButton::Right, |_, _, _| {})
        .into_any_element()
}

/// Margin / alignment guides: left, right and bottom margins, the 1.75" date line (page 1) or
/// continuation text top, the 4.5" signature axis, and the signing space of each signature.
fn render_guides(
    t: &Theme,
    doc: &RenderedDocument,
    page: &RenderedPage,
    s: f32,
) -> Vec<gpui::Div> {
    let color = guide_line_color(t);
    let m = doc.metrics.margins;
    let page_w = page.width_pt;
    let page_h = page.height_pt;
    let top_line = if page.is_continuation {
        continuation_text_top(doc.line_height_pt)
    } else {
        m.top_to_date_pt
    };

    let vline = |x_pt: f32| {
        div()
            .absolute()
            .left(px(x_pt * s))
            .top(px(0.0))
            .w(px(1.0))
            .h(px(page_h * s))
            .bg(color)
    };
    let hline = |y_pt: f32| {
        div()
            .absolute()
            .left(px(0.0))
            .top(px(y_pt * s))
            .w(px(page_w * s))
            .h(px(1.0))
            .bg(color)
    };
    let tag = |x_pt: f32, y_pt: f32, text: &str| {
        div()
            .absolute()
            .left(px(x_pt * s + 3.0))
            .top(px(y_pt * s + 2.0))
            .text_size(px(9.0))
            .font_family("Helvetica Neue")
            .text_color(t.accent)
            .child(text.to_string())
    };

    let mut out = vec![
        vline(m.left_pt),
        vline(page_w - m.right_pt),
        vline(SIGNATURE_X_PT),
        hline(top_line),
        hline(page_h - m.bottom_pt),
        tag(SIGNATURE_X_PT, page_h - m.bottom_pt - 12.0, "4.5\""),
        tag(
            m.left_pt,
            top_line,
            &format!("{:.2}\"", top_line / INCH_PT),
        ),
        tag(m.left_pt, page_h - m.bottom_pt - 12.0, &format!("{:.2}\" margin", m.left_pt / INCH_PT)),
    ];

    for sig in doc.signatures.iter().filter(|r| r.page_index == page.index) {
        out.push(
            div()
                .absolute()
                .left(px(sig.x_pt * s))
                .top(px(sig.y_pt * s))
                .w(px(sig.width_pt * s))
                .h(px(sig.height_pt * s))
                .border_1()
                .border_color(color)
                .bg(t.accent.opacity(0.06)),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_layout::layout_document;

    #[test]
    fn zoom_steps_move_monotonically() {
        assert_eq!(next_step(100, true), 125);
        assert_eq!(next_step(100, false), 75);
        assert_eq!(next_step(93, true), 100);
        assert_eq!(next_step(93, false), 75);
        assert_eq!(next_step(300, true), 300);
        assert_eq!(next_step(50, false), 50);
    }

    #[test]
    fn fit_fills_pane_width() {
        let pane = 600.0;
        let s = fit_px_per_pt(pane);
        let sheet_px = LETTER_WIDTH_PT * s;
        assert!((sheet_px - (pane - 2.0 * PANE_PAD_PX)).abs() < 1e-3);
    }

    #[test]
    fn zoom_in_from_fit_goes_to_next_preset() {
        let mut st = PreviewState::default();
        // 45% of a 1280 window ≈ 576px pane → fit ≈ 0.94 px/pt ≈ 70%.
        st.zoom_in(576.0);
        assert_eq!(st.zoom, Zoom::Percent(75));
        st.zoom_out(576.0);
        assert_eq!(st.zoom, Zoom::Percent(50));
    }

    #[test]
    fn hundred_percent_is_true_96dpi_size() {
        let st = PreviewState {
            zoom: Zoom::Percent(100),
            ..Default::default()
        };
        assert!((LETTER_WIDTH_PT * st.px_per_pt(500.0) - 816.0).abs() < 1e-3);
        assert_eq!(st.effective_percent(500.0), 100);
    }

    #[test]
    fn element_kinds_map_to_editor_fields() {
        assert_eq!(
            field_for_element(ElementKind::Subject, 0),
            Some(EditorField::Subject)
        );
        assert_eq!(
            field_for_element(ElementKind::ParagraphText, 3),
            Some(EditorField::Paragraph(3))
        );
        assert_eq!(field_for_element(ElementKind::PageNumber, 0), None);
    }

    #[test]
    fn paragraph_indices_follow_labels_across_pages() {
        let doc = mfr_core::instantiate_template("mfr-meeting");
        let rendered = layout_document(&doc);
        let mut seen = 0;
        let mut max_idx = 0;
        for page in &rendered.pages {
            let (idx, s) = paragraph_indices(page, seen);
            seen = s;
            max_idx = max_idx.max(idx.into_iter().max().unwrap_or(0));
        }
        let expected = if doc.paragraphs.len() == 1 { 0 } else { doc.paragraphs.len() - 1 };
        assert_eq!(max_idx, expected);
    }
}
