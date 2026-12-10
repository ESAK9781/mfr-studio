use gpui::{Context, FontWeight, Hsla, SharedString, div, prelude::*, px};
use mfr_core::MfrDocument;
use mfr_lint::{Diagnostic, DiagnosticTarget, FixAction, Severity, lint_summary};

use crate::theme::{Theme, render_keycap};

/// Severity filter for the bottom Diagnostics Drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiagnosticFilter {
    #[default]
    All,
    Errors,
    Warnings,
    Info,
}

impl DiagnosticFilter {
    pub fn matches(&self, severity: Severity) -> bool {
        match self {
            Self::All => true,
            Self::Errors => severity == Severity::Error,
            Self::Warnings => severity == Severity::Warning,
            Self::Info => severity == Severity::Info,
        }
    }
}

/// Interactive state for the collapsible bottom Diagnostics Drawer.
#[derive(Debug, Default, Clone)]
pub struct DiagnosticsDrawerState {
    pub filter: DiagnosticFilter,
}

/// Actions emitted by the Diagnostics Drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticsAction {
    JumpToTarget(DiagnosticTarget),
    ApplyFix(FixAction),
    FixAllSafe,
    SetFilter(DiagnosticFilter),
    Close,
}

/// Returns diagnostics matching the active severity filter.
pub fn filter_diagnostics(
    diagnostics: &[Diagnostic],
    filter: DiagnosticFilter,
) -> Vec<&Diagnostic> {
    diagnostics
        .iter()
        .filter(|d| filter.matches(d.severity))
        .collect()
}

/// Counts how many diagnostics carry a safe one-click auto-fix.
pub fn count_safe_fixes(diagnostics: &[Diagnostic]) -> usize {
    diagnostics
        .iter()
        .filter(|d| d.fix.as_ref().is_some_and(FixAction::is_safe))
        .count()
}

/// Formats a human-readable location label for a [`DiagnosticTarget`].
pub fn target_label(target: &DiagnosticTarget, doc: &MfrDocument) -> String {
    match target {
        DiagnosticTarget::Header(field) => format!("Header: {field}"),
        DiagnosticTarget::Paragraph(id) => doc
            .paragraphs
            .iter()
            .position(|p| p.id == *id)
            .map(|idx| format!("Paragraph {}", idx + 1))
            .unwrap_or_else(|| "Paragraph".to_string()),
        DiagnosticTarget::Signature => "Signature Block".to_string(),
        DiagnosticTarget::Attachment(id) => doc
            .attachments
            .iter()
            .position(|a| a.id == *id)
            .map(|idx| format!("Attachment {}", idx + 1))
            .unwrap_or_else(|| "Attachment".to_string()),
        DiagnosticTarget::Document => "Document".to_string(),
    }
}

/// Concise label for a one-click [`FixAction`] button.
pub fn fix_button_label(fix: &FixAction) -> &'static str {
    match fix {
        FixAction::RemoveFromField => "Fix: Remove FROM:",
        FixAction::TitleCaseSubject => "Fix: Title Case",
        FixAction::NormalizeDates => "Fix: Normalize Date",
        FixAction::FixCityStateZip => "Fix: City/State/ZIP",
        FixAction::StripHq => "Fix: Strip HQ",
        FixAction::UnnumberSingleParagraph => "Fix: Unnumber",
        FixAction::OutdentOverDepth => "Fix: Outdent",
        FixAction::InsertContactTemplate => "Insert Contact",
        FixAction::SpellOutSignatureRank => "Fix: Spell Out Rank",
        FixAction::EnableAutoFitFont => "Fix: Auto-Fit Font",
        FixAction::StripSignatureDegrees => "Fix: Strip Degrees",
        FixAction::RemoveAuthorityLine => "Remove Authority",
    }
}

/// Renders the collapsible bottom Tongue & Quill Diagnostics Drawer.
pub fn render_diagnostics_drawer<V, F>(
    state: &DiagnosticsDrawerState,
    diagnostics: &[Diagnostic],
    doc: &MfrDocument,
    theme: Theme,
    on_action: F,
    cx: &mut Context<V>,
) -> impl IntoElement
where
    V: 'static,
    F: Fn(&mut V, DiagnosticsAction, &mut Context<V>) + Clone + 'static,
{
    let summary = lint_summary(diagnostics);
    let safe_fix_count = count_safe_fixes(diagnostics);
    let visible = filter_diagnostics(diagnostics, state.filter);

    let on_fix_all = on_action.clone();
    let on_close = on_action.clone();

    let filter_pill = |id: &'static str,
                       label: String,
                       filter_val: DiagnosticFilter,
                       active: bool,
                       dot_color: Option<Hsla>,
                       active_bg: Hsla,
                       active_text: Hsla,
                       cb: &F,
                       cx: &mut Context<V>| {
        let cb = cb.clone();
        div()
            .id(id)
            .px(px(8.0))
            .py(px(3.0))
            .rounded_sm()
            .text_xs()
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .cursor_pointer()
            .bg(if active { active_bg } else { theme.bg_panel })
            .text_color(if active {
                active_text
            } else {
                theme.text_muted
            })
            .hover(move |s| {
                if active {
                    s
                } else {
                    s.bg(theme.bg_hover).text_color(theme.text_primary)
                }
            })
            .flex()
            .items_center()
            .gap(px(5.0))
            .when_some(dot_color, |pill, color| {
                pill.child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(color))
            })
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                cb(this, DiagnosticsAction::SetFilter(filter_val), cx);
            }))
    };

    div()
        .id("diagnostics-drawer")
        .flex_none()
        .max_h(px(264.0))
        .w_full()
        .bg(theme.bg_panel)
        .border_t_1()
        .border_color(theme.border_strong())
        .flex()
        .flex_col()
        .overflow_hidden()
        // Drawer header bar
        .child(
            div()
                .h(px(36.0))
                .px_3()
                .bg(theme.bg_panel)
                .border_b_1()
                .border_color(theme.border_subtle())
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_primary)
                                .pr_1()
                                .child("AFH 33-337 DIAGNOSTICS"),
                        )
                        .child(filter_pill(
                            "diag-filter-all",
                            format!("All ({})", summary.total()),
                            DiagnosticFilter::All,
                            state.filter == DiagnosticFilter::All,
                            None,
                            theme.bg_hover,
                            theme.text_primary,
                            &on_action,
                            cx,
                        ))
                        .child(filter_pill(
                            "diag-filter-errors",
                            format!("Errors ({})", summary.errors),
                            DiagnosticFilter::Errors,
                            state.filter == DiagnosticFilter::Errors,
                            Some(theme.error),
                            theme.error_soft(),
                            theme.error,
                            &on_action,
                            cx,
                        ))
                        .child(filter_pill(
                            "diag-filter-warnings",
                            format!("Warnings ({})", summary.warnings),
                            DiagnosticFilter::Warnings,
                            state.filter == DiagnosticFilter::Warnings,
                            Some(theme.warning),
                            theme.warning_soft(),
                            theme.warning,
                            &on_action,
                            cx,
                        ))
                        .child(filter_pill(
                            "diag-filter-info",
                            format!("Info ({})", summary.infos),
                            DiagnosticFilter::Info,
                            state.filter == DiagnosticFilter::Info,
                            Some(theme.accent),
                            theme.accent_soft(),
                            theme.accent,
                            &on_action,
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(safe_fix_count > 0, |bar| {
                            bar.child(
                                div()
                                    .id("diag-fix-all")
                                    .px(px(9.0))
                                    .py(px(3.5))
                                    .rounded_sm()
                                    .bg(theme.accent)
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.on_accent)
                                    .hover(|s| s.opacity(0.9))
                                    .cursor_pointer()
                                    .child(format!("Fix All ({safe_fix_count})"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        on_fix_all(this, DiagnosticsAction::FixAllSafe, cx);
                                    })),
                            )
                        })
                        .child(
                            div()
                                .id("diag-close")
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.8))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    on_close(this, DiagnosticsAction::Close, cx);
                                }))
                                .child(render_keycap("Close", theme)),
                        ),
                ),
        )
        // Diagnostic rows
        .child(
            div()
                .id("diagnostics-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .when(visible.is_empty(), |list| {
                    let empty_msg = if diagnostics.is_empty() {
                        "No Tongue & Quill violations — document is AFH 33-337 compliant."
                    } else {
                        "No diagnostics match the selected severity filter."
                    };
                    let color = if diagnostics.is_empty() {
                        theme.success
                    } else {
                        theme.text_muted
                    };
                    list.child(
                        div()
                            .py_5()
                            .flex()
                            .justify_center()
                            .text_xs()
                            .text_color(color)
                            .child(empty_msg),
                    )
                })
                .children(visible.into_iter().enumerate().map(|(idx, diag)| {
                    let (sev_label, sev_color, sev_bg) = match diag.severity {
                        Severity::Error => ("ERR", theme.error, theme.error_soft()),
                        Severity::Warning => ("WARN", theme.warning, theme.warning_soft()),
                        Severity::Info => ("INFO", theme.accent, theme.accent_soft()),
                    };
                    let target = diag.target.clone();
                    let target_text = target_label(&target, doc);
                    let fix = diag.fix.clone();
                    let on_jump = on_action.clone();
                    let on_fix = on_action.clone();

                    div()
                        .id(SharedString::from(format!("diag-row-{idx}-{}", diag.rule_id)))
                        .px_3()
                        .py(px(8.0))
                        .rounded_md()
                        .bg(theme.bg_elevated)
                        .border_1()
                        .border_color(theme.border_subtle())
                        .hover(move |s| s.bg(theme.bg_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            on_jump(this, DiagnosticsAction::JumpToTarget(target.clone()), cx);
                        }))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .px(px(5.5))
                                                .py(px(1.5))
                                                .rounded_sm()
                                                .bg(sev_bg)
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(sev_color)
                                                .child(sev_label),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.text_primary)
                                                .child(diag.rule_id),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.text_muted)
                                                .child(target_text),
                                        )
                                        .child(
                                            div()
                                                .px(px(5.5))
                                                .py(px(1.0))
                                                .rounded_sm()
                                                .bg(theme.bg_input)
                                                .border_1()
                                                .border_color(theme.border_subtle())
                                                .text_size(px(10.5))
                                                .text_color(theme.text_muted)
                                                .child(diag.reference),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.text_primary)
                                        .child(diag.message.clone()),
                                ),
                        )
                        .when_some(fix, |row, fix_action| {
                            let label = fix_button_label(&fix_action);
                            row.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "diag-fix-{idx}-{}",
                                        diag.rule_id
                                    )))
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded_sm()
                                    .bg(theme.accent_soft())
                                    .border_1()
                                    .border_color(theme.accent_border())
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.accent)
                                    .hover(move |s| {
                                        s.bg(theme.accent).text_color(theme.on_accent)
                                    })
                                    .cursor_pointer()
                                    .child(label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        on_fix(
                                            this,
                                            DiagnosticsAction::ApplyFix(fix_action.clone()),
                                            cx,
                                        );
                                    })),
                            )
                        })
                })),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::{OriginAddress, Paragraph};
    use mfr_layout::compute_layout_metrics;
    use mfr_lint::{apply_all_safe_fixes, apply_fix, lint_document};

    #[test]
    fn filters_diagnostics_and_resolves_target_labels() {
        let mut doc = MfrDocument::new_mfr("lowercase subject line");
        doc.from = Some(OriginAddress {
            org_symbol: "20 FW/CC".into(),
            street_address: None,
            city_state_zip: None,
        });
        doc.paragraphs = vec![
            Paragraph::new(0, "Parent paragraph."),
            Paragraph::new(1, "Orphan subparagraph."),
            Paragraph::new(0, "Closing paragraph."),
        ];
        let p2_id = doc.paragraphs[1].id;

        let metrics = compute_layout_metrics(&doc);
        let diags = lint_document(&doc, &metrics);

        assert!(!filter_diagnostics(&diags, DiagnosticFilter::Errors).is_empty());
        assert!(!filter_diagnostics(&diags, DiagnosticFilter::Warnings).is_empty());
        assert!(count_safe_fixes(&diags) >= 2);
        assert_eq!(target_label(&DiagnosticTarget::Paragraph(p2_id), &doc), "Paragraph 2");
        assert_eq!(
            target_label(&DiagnosticTarget::Header("SUBJECT"), &doc),
            "Header: SUBJECT"
        );
    }

    #[test]
    fn fix_all_safe_and_single_fix_clear_diagnostics() {
        let mut doc = MfrDocument::new_mfr("improper lowercase subject");
        doc.from = Some(OriginAddress {
            org_symbol: "20 FW/CC".into(),
            street_address: None,
            city_state_zip: None,
        });
        let metrics = compute_layout_metrics(&doc);
        let diags = lint_document(&doc, &metrics);
        assert_eq!(count_safe_fixes(&diags), 2);

        let applied = apply_all_safe_fixes(&mut doc, &metrics);
        assert_eq!(applied, 2);

        let metrics_after = compute_layout_metrics(&doc);
        let diags_after = lint_document(&doc, &metrics_after);
        assert!(diags_after.is_empty());

        // Single fix button label coverage & idempotence
        assert_eq!(
            fix_button_label(&FixAction::TitleCaseSubject),
            "Fix: Title Case"
        );
        apply_fix(&mut doc, &FixAction::RemoveFromField);
        assert!(doc.from.is_none());
    }
}
