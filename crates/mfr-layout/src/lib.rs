//! AFH 33-337 page geometry, dynamic margin calculation, paragraph indentation,
//! pagination, and orphan-signature auto-fit engine.
//!
//! Shared by both the GPUI live preview and the PDF/DOCX exporters so preview == print.

use mfr_core::{MfrDocument, compute_paragraph_labels};
use serde::{Deserialize, Serialize};

/// US Letter dimensions in typographic points (`1 inch = 72 pt`).
pub const LETTER_WIDTH_PT: f32 = 612.0;
pub const LETTER_HEIGHT_PT: f32 = 792.0;
pub const INCH_PT: f32 = 72.0;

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
    pub estimated_body_lines: usize,
    pub page_count: usize,
    pub signature_orphaned: bool,
    pub signature_x_pt: f32,
}

/// Computes layout metrics for a document.
///
/// NOTE: This boilerplate implementation uses character-width estimation for Times New Roman.
/// See `TASKS.md` (Task L1/L2) for full glyph-metric wrapping and multi-page element placement.
pub fn compute_layout_metrics(doc: &MfrDocument) -> LayoutMetrics {
    let base_chars_per_line: usize = 78;
    let labels = compute_paragraph_labels(&doc.paragraphs);

    let estimated_body_lines: usize = doc
        .paragraphs
        .iter()
        .zip(labels.iter())
        .map(|(p, lbl)| {
            let total_chars = lbl.text.len() + 2 + p.text.len();
            total_chars.div_ceil(base_chars_per_line).max(1)
        })
        .sum();

    let margins = if doc.auto_margins {
        PageMargins::for_line_count(estimated_body_lines)
    } else {
        PageMargins::standard()
    };

    // Rough page-line capacity at 12pt Times New Roman (~42 lines on page 1, ~52 on continuation).
    let header_lines = 8 + doc.references.len() * 2;
    let paragraph_gaps = doc.paragraphs.len().saturating_sub(1);
    let closing_lines = 7 + doc.attachments.len() + doc.courtesy_copies.len();
    let total_lines = header_lines + estimated_body_lines + paragraph_gaps + closing_lines;

    let mut font_size_pt = 12.0_f32;
    let mut page_count = if total_lines <= 44 {
        1
    } else {
        1 + (total_lines - 44).div_ceil(52)
    };

    // Check if signature block alone spills onto a new page; auto-scale down to 11pt or 10pt.
    let overflow_on_last = if page_count > 1 {
        (total_lines - 44) % 52
    } else {
        0
    };
    let mut signature_orphaned = page_count > 1 && overflow_on_last > 0 && overflow_on_last <= closing_lines;

    if signature_orphaned && doc.auto_fit_font {
        if overflow_on_last <= 5 {
            font_size_pt = 11.0;
            page_count = page_count.saturating_sub(1).max(1);
            signature_orphaned = false;
        } else if overflow_on_last <= 10 {
            font_size_pt = 10.0;
            page_count = page_count.saturating_sub(1).max(1);
            signature_orphaned = false;
        }
    }

    LayoutMetrics {
        font_size_pt,
        margins,
        estimated_body_lines,
        page_count,
        signature_orphaned,
        signature_x_pt: 4.5 * INCH_PT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_memo_uses_wider_margins() {
        let doc = MfrDocument::new_mfr("Short Test");
        let metrics = compute_layout_metrics(&doc);
        assert_eq!(metrics.margins.left_pt, 1.5 * INCH_PT);
        assert_eq!(metrics.page_count, 1);
    }
}
