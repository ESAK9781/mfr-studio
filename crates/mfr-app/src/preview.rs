//! Zoom, margin-guide and click-to-focus state shared by the paper canvas (`canvas.rs`).
//!
//! The canvas renders [`mfr_layout::RenderedDocument`] — the exact geometry the PDF exporter
//! uses — so preview == print. This module owns the zoom model and the AFH 33-337 margin
//! guide overlay drawn on each sheet.

use gpui::{ScrollHandle, actions, div, prelude::*, px};
use mfr_layout::{
    INCH_PT, LETTER_WIDTH_PT, PageMargins, RenderedDocument, RenderedPage, SIGNATURE_X_PT,
    continuation_text_top,
};

use crate::theme::Theme;

actions!(preview, [ZoomIn, ZoomOut, ZoomFit, ToggleGuides]);

/// Room kept on each side of the sheet for the floating gutter controls, in pixels.
pub const GUTTER_PX: f32 = 72.0;
/// Extra breathing room between the gutters and the canvas edge, in pixels.
const CANVAS_SIDE_PAD_PX: f32 = 12.0;
/// "Fit" never blows the sheet up past this scale (≈105% of true size) on wide windows.
const FIT_MAX_PX_PER_PT: f32 = 1.40;
/// Pixels per typographic point at 100% zoom (CSS inch: 96 px / 72 pt).
const PX_PER_PT_100: f32 = 96.0 / 72.0;
/// Percent zoom presets cycled by `Cmd/Ctrl +` / `Cmd/Ctrl -`.
const ZOOM_STEPS: [u16; 7] = [50, 75, 100, 125, 150, 200, 300];

/// Zoom level of the paper canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Zoom {
    /// Whole page width (plus gutters) fits the canvas.
    Fit,
    /// Fixed percentage of true (96 dpi) size.
    Percent(u16),
}

/// Canvas zoom/guides state owned by the workspace.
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

/// Scale (px/pt) at which a letter sheet plus both gutters fills the canvas width, capped so
/// the page never balloons past ~105% on very wide windows.
pub fn fit_px_per_pt(canvas_px: f32) -> f32 {
    ((canvas_px - 2.0 * (GUTTER_PX + CANVAS_SIDE_PAD_PX)) / LETTER_WIDTH_PT).clamp(0.3, FIT_MAX_PX_PER_PT)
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

/// Margins a page is laid out with: page 1 uses the document's (possibly widened, short-memo)
/// margins; continuation pages always use 1" margins (AFH 33-337 p. 179).
pub fn page_margins(doc: &RenderedDocument, page: &RenderedPage) -> PageMargins {
    if page.is_continuation {
        PageMargins::standard()
    } else {
        doc.metrics.margins
    }
}

/// Margin / alignment guides: left, right and bottom margins, the 1.75" date line (page 1) or
/// continuation text top, the 4.5" signature axis, and the signing space of each signature.
pub fn render_guides(
    t: &Theme,
    doc: &RenderedDocument,
    page: &RenderedPage,
    s: f32,
) -> Vec<gpui::Div> {
    let color = t.accent.opacity(0.55);
    let m = page_margins(doc, page);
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
            .font_family(crate::platform::fonts::preview_sans())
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
    fn fit_fills_canvas_between_gutters_and_caps_on_wide_windows() {
        let canvas = 900.0;
        let s = fit_px_per_pt(canvas);
        let sheet_px = LETTER_WIDTH_PT * s;
        assert!((sheet_px - (canvas - 2.0 * (GUTTER_PX + CANVAS_SIDE_PAD_PX))).abs() < 1e-3);
        // Big, central page at the default 1280px window, but never absurdly large.
        assert!(LETTER_WIDTH_PT * fit_px_per_pt(1280.0) > 800.0);
        assert!((fit_px_per_pt(4000.0) - FIT_MAX_PX_PER_PT).abs() < 1e-6);
    }

    #[test]
    fn zoom_in_from_fit_goes_to_next_preset() {
        let mut st = PreviewState::default();
        // 900px canvas → fit ≈ 1.2 px/pt ≈ 90%.
        st.zoom_in(900.0);
        assert_eq!(st.zoom, Zoom::Percent(100));
        st.zoom_out(900.0);
        assert_eq!(st.zoom, Zoom::Percent(75));
    }

    #[test]
    fn continuation_pages_use_one_inch_margins() {
        let mut doc = mfr_core::MfrDocument::new_mfr("Short");
        doc.auto_margins = true;
        doc.paragraphs = vec![mfr_core::Paragraph::new(0, "Brief.")];
        let mut r = mfr_layout::layout_document(&doc);
        let mut cont = r.pages[0].clone();
        cont.is_continuation = true;
        cont.index = 1;
        r.pages.push(cont.clone());
        let m = page_margins(&r, &cont);
        assert!((m.left_pt - INCH_PT).abs() < 1e-3);
        assert!((m.right_pt - INCH_PT).abs() < 1e-3);
        assert_eq!(page_margins(&r, &r.pages[0]).left_pt, r.metrics.margins.left_pt);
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
}
