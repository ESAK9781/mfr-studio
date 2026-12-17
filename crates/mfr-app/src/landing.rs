//! Sleek, minimalist Landing / Home Page shown on app startup.
//!
//! Displays an ultra-thin top navbar (brand mark, live search bar, Open `.mfr`,
//! Settings, Dark/Light toggle), a horizontal `"New from Template"` card strip
//! with miniature US Letter previews, and a `"Recent Documents"` list backed by
//! `LocalStore`.

use std::collections::HashMap;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use gpui::{
    Context, Entity, FontWeight, Hsla, ScrollHandle, SharedString, Subscription, Window, div, point,
    prelude::*, px, rgba,
};
use mfr_core::{DocumentKind, MfrDocument, TemplateSpec, builtin_templates};
use mfr_layout::compute_layout_metrics;
use mfr_lint::{lint_document, lint_summary};
use mfr_store::{CustomTemplate, SetupStatus};
use uuid::Uuid;

use crate::text_input::{InputColors, TextInput, TextInputEvent};
use crate::theme::{Theme, format_shortcut};
use crate::workspace::{WorkspaceView, search_library_documents};

/// Compact AFH 33-337 compliance status for a recent document row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComplianceStatus {
    Clean,
    Warnings(usize),
    Errors(usize),
}

impl ComplianceStatus {
    pub fn label(self) -> String {
        match self {
            Self::Clean => "AFH 33-337 compliant".to_string(),
            Self::Warnings(1) => "1 warning".to_string(),
            Self::Warnings(n) => format!("{n} warnings"),
            Self::Errors(1) => "1 error".to_string(),
            Self::Errors(n) => format!("{n} errors"),
        }
    }

    pub fn color(self, t: Theme) -> Hsla {
        match self {
            Self::Clean => t.success,
            Self::Warnings(_) => t.warning,
            Self::Errors(_) => t.error,
        }
    }
}

/// Cached layout & lint summary for a document row on the Landing Page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocMetricsSummary {
    pub compliance: ComplianceStatus,
    pub page_count: usize,
    pub word_count: usize,
}

/// Interactive state owned by [`WorkspaceView`] for the Landing Page.
pub struct LandingState {
    pub search_input: Entity<TextInput>,
    pub template_strip_scroll: ScrollHandle,
    _search_sub: Subscription,
    /// Memoized `(page_count, word_count, compliance)` keyed by `(doc.id, doc.updated_at)`.
    metrics_cache: HashMap<(Uuid, DateTime<Utc>), DocMetricsSummary>,
}

impl LandingState {
    pub fn new(cx: &mut Context<WorkspaceView>) -> Self {
        let search_input = cx.new(|cx| {
            TextInput::new("", cx)
                .placeholder("Search recent documents\u{2026}")
                .multiline(false)
        });
        let search_sub = cx.subscribe(
            &search_input,
            |ws: &mut WorkspaceView, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    cx.notify();
                }
                TextInputEvent::Enter => {
                    let query = ws.landing.query(cx);
                    let docs = search_library_documents(
                        ws.store.as_ref(),
                        &ws.recent_documents,
                        &query,
                    );
                    if let Some(first) = docs.first() {
                        let id = first.id;
                        ws.open_recent_document(id);
                        cx.notify();
                    }
                }
                _ => {}
            },
        );
        Self {
            search_input,
            template_strip_scroll: ScrollHandle::new(),
            _search_sub: search_sub,
            metrics_cache: HashMap::new(),
        }
    }

    pub fn scroll_templates_by(&self, delta_x: f32) {
        let mut offset = self.template_strip_scroll.offset();
        let max_x = f32::from(self.template_strip_scroll.max_offset().x).max(0.0);
        let next_x = (f32::from(offset.x) + delta_x).clamp(-max_x, 0.0);
        offset.x = px(next_x);
        self.template_strip_scroll.set_offset(point(offset.x, offset.y));
    }

    pub fn query(&self, cx: &Context<WorkspaceView>) -> String {
        self.search_input.read(cx).text().to_string()
    }

    pub fn clear_search(&self, cx: &mut Context<WorkspaceView>) {
        self.search_input.update(cx, |input, cx| {
            input.set_text("", cx);
        });
    }

    pub fn sync_theme(&self, t: Theme, cx: &mut Context<WorkspaceView>) {
        let colors = InputColors {
            placeholder: t.text_muted.opacity(0.65),
            cursor: t.accent,
            selection: t.accent.opacity(0.28),
        };
        self.search_input.update(cx, |input, cx| {
            input.set_colors(colors, cx);
        });
    }

    pub fn summary_for(&mut self, doc: &MfrDocument) -> DocMetricsSummary {
        let key = (doc.id, doc.updated_at);
        if let Some(&cached) = self.metrics_cache.get(&key) {
            return cached;
        }
        let summary = compute_doc_summary(doc);
        // Keep cache bounded even across long sessions.
        if self.metrics_cache.len() > 256 {
            self.metrics_cache.clear();
        }
        self.metrics_cache.insert(key, summary);
        summary
    }
}

/// Computes page count, word count, and AFH 33-337 compliance status for a document.
pub fn compute_doc_summary(doc: &MfrDocument) -> DocMetricsSummary {
    let metrics = compute_layout_metrics(doc);
    let diags = lint_document(doc, &metrics);
    let summary = lint_summary(&diags);
    let compliance = if summary.errors > 0 {
        ComplianceStatus::Errors(summary.errors)
    } else if summary.warnings > 0 {
        ComplianceStatus::Warnings(summary.warnings)
    } else {
        ComplianceStatus::Clean
    };
    DocMetricsSummary {
        compliance,
        page_count: metrics.page_count.max(1),
        word_count: doc.word_count(),
    }
}

/// Concise badge text for a [`DocumentKind`].
pub fn short_kind_badge(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::MfrSeparatePage => "MFR",
        DocumentKind::MfrExplanatoryNote => "Explanatory MFR",
        DocumentKind::MfrCompactNote => "Compact MFR",
        DocumentKind::OfficialMemo => "Official Memo",
        DocumentKind::InTurnMemo => "IN TURN",
        DocumentKind::IndorsementMemo => "Indorsement",
        DocumentKind::DecisionMemo => "Decision Memo",
    }
}

/// Formats a document's `updated_at` timestamp into a concise relative string.
pub fn format_relative_time(updated_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - updated_at).num_seconds();
    if secs < 60 {
        return "Just now".to_string();
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins}m ago");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    let days = hours / 24;
    if days == 1 {
        return "Yesterday".to_string();
    }
    if days < 7 {
        return format!("{days}d ago");
    }
    updated_at.format("%d %b %Y").to_string()
}

/// Extracts an optional `.mfr` / `.mfr.json` startup file path from CLI arguments.
#[cfg_attr(target_family = "wasm", allow(dead_code))]
pub fn parse_cli_mfr_arg<I, S>(args: I) -> Option<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter().skip(1).find_map(|raw| {
        let s = raw.as_ref();
        if s.starts_with('-') {
            return None;
        }
        let lower = s.to_ascii_lowercase();
        if lower.ends_with(".mfr") || lower.ends_with(".mfr.json") {
            Some(PathBuf::from(s))
        } else {
            None
        }
    })
}

/// Renders the full Landing Page screen (ultra-thin top navbar + scrollable body).
pub fn render_landing(
    ws: &mut WorkspaceView,
    _window: &mut Window,
    cx: &mut Context<WorkspaceView>,
) -> impl IntoElement {
    let t = ws.theme;
    ws.landing.sync_theme(t, cx);
    let query = ws.landing.query(cx);
    let filtered_docs = search_library_documents(ws.store.as_ref(), &ws.recent_documents, &query);
    let now = Utc::now();

    let doc_rows: Vec<(MfrDocument, DocMetricsSummary, Option<String>)> = filtered_docs
        .into_iter()
        .map(|doc| {
            let summary = ws.landing.summary_for(&doc);
            let file_name = ws.file_name_for_document(doc.id);
            (doc, summary, file_name)
        })
        .collect();

    let total_docs = ws.recent_documents.len();
    let templates = builtin_templates();
    let custom_templates: Vec<CustomTemplate> = ws.custom_templates.clone();

    div()
        .id("landing-screen")
        .flex_1()
        .min_h_0()
        .w_full()
        .bg(t.bg_app)
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(render_landing_navbar(ws, !query.is_empty(), cx))
        .child(
            div()
                .id("landing-scroll-body")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .child(
                    div()
                        .w_full()
                        .max_w(px(1080.0))
                        .mx_auto()
                        .px(px(36.0))
                        .py(px(28.0))
                        .flex()
                        .flex_col()
                        .gap(px(28.0))
                        .when(ws.app_settings.setup_status != SetupStatus::Completed, |el| {
                            el.child(render_setup_banner(t, cx))
                        })
                        .child(render_templates_section(
                            &templates,
                            &custom_templates,
                            &ws.landing.template_strip_scroll,
                            t,
                            cx,
                        ))
                        .child(render_recent_section(
                            &doc_rows,
                            total_docs,
                            &query,
                            now,
                            t,
                            cx,
                        )),
                ),
        )
}

/// Ultra-thin 36px top navbar: brand mark, compact search input, Open `.mfr`, Settings, Theme.
/// Shown until the setup wizard is finished: nothing personal is filled in before then.
fn render_setup_banner(t: Theme, cx: &mut Context<WorkspaceView>) -> impl IntoElement {
    div()
        .id("landing-setup-banner")
        .w_full()
        .px_4()
        .py_3()
        .rounded(px(10.0))
        .bg(t.accent.opacity(0.10))
        .border_1()
        .border_color(t.accent.opacity(0.45))
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .child("Finish setting up MFR Studio"),
                )
                .child(div().text_xs().text_color(t.text_muted).child(
                    "Add your name, office symbol, and letterhead so new memos fill in your signature block. USAFA cadets can use the one-click cadet preset.",
                )),
        )
        .child(
            div()
                .id("landing-setup-start")
                .flex_none()
                .h(px(28.0))
                .px_3()
                .flex()
                .items_center()
                .rounded(px(6.0))
                .bg(t.accent)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.on_accent)
                .hover(|s| s.opacity(0.88))
                .cursor_pointer()
                .child("Set up now")
                .on_click(cx.listener(|this, _, window, cx| this.open_setup_wizard(window, cx))),
        )
}

fn render_landing_navbar(
    ws: &WorkspaceView,
    has_query: bool,
    cx: &mut Context<WorkspaceView>,
) -> impl IntoElement {
    let t = ws.theme;

    div()
        .flex_none()
        .h(px(36.0))
        .w_full()
        .px_3()
        .bg(t.bg_panel)
        .border_b_1()
        .border_color(t.border)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        // Left: subtle brand mark + title
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .child(render_brand_mark(t))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .child("MFR Studio"),
                ),
        )
        // Center: compact search input filtering recent documents
        .child(
            div()
                .flex_1()
                .min_w_0()
                .max_w(px(360.0))
                .h(px(24.0))
                .px_2()
                .rounded(px(6.0))
                .bg(t.bg_input)
                .border_1()
                .border_color(t.border)
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.0))
                        .text_color(t.text_muted.opacity(0.85))
                        .child(crate::platform::fonts::search_glyph()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(t.text_primary)
                        .child(ws.landing.search_input.clone()),
                )
                .when(has_query, |el| {
                    el.child(
                        div()
                            .id("landing-clear-search")
                            .flex_none()
                            .px(px(4.0))
                            .rounded(px(4.0))
                            .text_xs()
                            .text_color(t.text_muted)
                            .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                            .cursor_pointer()
                            .child("\u{00d7}")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.landing.clear_search(cx);
                                cx.notify();
                            })),
                    )
                }),
        )
        // Right: Open .mfr, Settings, Dark/Light toggle
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    nav_button("landing-open-mfr", "Open .mfr", t).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.open_mfr_file_dialog(window, cx);
                        },
                    )),
                )
                .child(
                    nav_button("landing-settings", "Settings", t).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.open_settings(window, cx);
                        },
                    )),
                )
                .child(div().flex_none().w(px(1.0)).h(px(14.0)).bg(t.border))
                .child(
                    nav_button(
                        "landing-toggle-theme",
                        if t.is_dark { "Light" } else { "Dark" },
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_theme();
                        cx.notify();
                    })),
                ),
        )
}

/// Subtle geometric paper-sheet brand mark rendered with pure GPUI primitives.
fn render_brand_mark(t: Theme) -> impl IntoElement {
    div()
        .flex_none()
        .size(px(18.0))
        .rounded(px(4.0))
        .bg(t.accent.opacity(0.14))
        .border_1()
        .border_color(t.accent.opacity(0.35))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(2.0))
        .child(div().w(px(9.0)).h(px(1.5)).rounded_full().bg(t.accent))
        .child(
            div()
                .w(px(9.0))
                .h(px(1.5))
                .rounded_full()
                .bg(t.accent.opacity(0.65)),
        )
        .child(
            div()
                .w(px(6.0))
                .h(px(1.5))
                .rounded_full()
                .bg(t.accent.opacity(0.45)),
        )
}

/// `"New from Template"` horizontal card strip (built-in AFH 33-337 + custom templates).
fn render_templates_section(
    templates: &[TemplateSpec],
    custom_templates: &[CustomTemplate],
    strip_scroll: &ScrollHandle,
    t: Theme,
    cx: &mut Context<WorkspaceView>,
) -> impl IntoElement {
    let total_templates = templates.len() + custom_templates.len();
    let gallery_label = format!("Template Gallery {}", format_shortcut("Cmd/Ctrl+N"));

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .w_full()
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
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text_muted)
                                .child("NEW FROM TEMPLATE"),
                        )
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded_full()
                                .bg(t.bg_panel)
                                .border_1()
                                .border_color(t.border)
                                .text_size(px(10.0))
                                .text_color(t.text_muted)
                                .child(format!("{total_templates}")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .id("landing-strip-left")
                                        .size(px(22.0))
                                        .rounded(px(5.0))
                                        .bg(t.bg_panel)
                                        .border_1()
                                        .border_color(t.border)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_xs()
                                        .text_color(t.text_muted)
                                        .hover(move |s| {
                                            s.bg(t.bg_hover)
                                                .border_color(t.border_strong())
                                                .text_color(t.text_primary)
                                        })
                                        .cursor_pointer()
                                        .child("\u{2039}")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.landing.scroll_templates_by(392.0);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("landing-strip-right")
                                        .size(px(22.0))
                                        .rounded(px(5.0))
                                        .bg(t.bg_panel)
                                        .border_1()
                                        .border_color(t.border)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_xs()
                                        .text_color(t.text_muted)
                                        .hover(move |s| {
                                            s.bg(t.bg_hover)
                                                .border_color(t.border_strong())
                                                .text_color(t.text_primary)
                                        })
                                        .cursor_pointer()
                                        .child("\u{203a}")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.landing.scroll_templates_by(-392.0);
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .id("landing-all-templates")
                                .px_2()
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .text_xs()
                                .text_color(t.text_muted)
                                .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                                .cursor_pointer()
                                .child(gallery_label)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_template_gallery_in(window, cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("landing-new-blank")
                                .h(px(24.0))
                                .px(px(10.0))
                                .rounded(px(6.0))
                                .bg(t.accent)
                                .text_color(t.on_accent)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .flex()
                                .items_center()
                                .hover(|s| s.opacity(0.9))
                                .cursor_pointer()
                                .child("+ New Blank MFR")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.create_new_document();
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(
            div()
                .relative()
                .w_full()
                .child(
                    div()
                        .id("landing-template-strip")
                        .track_scroll(strip_scroll)
                        .w_full()
                        .overflow_x_scroll()
                        .pb_2()
                        .pr(px(36.0))
                        .flex()
                        .gap_3()
                        .children(templates.iter().map(|tpl| {
                            let id = tpl.id.clone();
                            render_template_card(
                                SharedString::from(format!("landing-tpl-{}", tpl.id)),
                                &tpl.name,
                                &tpl.description,
                                tpl.kind,
                                false,
                                tpl.id == "mfr-meeting"
                                    || tpl.id == "trip-report"
                                    || tpl.id == "after-action-report",
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_template(&id);
                                cx.notify();
                            }))
                        }))
                        .children(custom_templates.iter().map(|tpl| {
                            let id = tpl.id;
                            let desc = if tpl.description.trim().is_empty() {
                                "Saved custom template".to_string()
                            } else {
                                tpl.description.clone()
                            };
                            render_template_card(
                                SharedString::from(format!("landing-custom-tpl-{id}")),
                                &tpl.name,
                                &desc,
                                tpl.document.kind,
                                true,
                                tpl.document.paragraphs.len() > 1,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_custom_template(id);
                                cx.notify();
                            }))
                        })),
                )
                // Subtle right-edge scroll affordance button for mouse users
                .child(
                    div()
                        .id("landing-strip-edge-next")
                        .absolute()
                        .top(px(40.0))
                        .right(px(4.0))
                        .size(px(28.0))
                        .rounded_full()
                        .bg(t.bg_elevated.opacity(0.92))
                        .border_1()
                        .border_color(t.border_strong())
                        .shadow_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(t.text_primary)
                        .hover(move |s| {
                            s.bg(t.bg_hover)
                                .border_color(t.accent_border())
                                .text_color(t.accent)
                        })
                        .cursor_pointer()
                        .child("\u{203a}")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.landing.scroll_templates_by(-392.0);
                            cx.notify();
                        })),
                ),
        )
}

/// Single template launcher card with miniature US Letter paper preview.
fn render_template_card(
    element_id: SharedString,
    title: &str,
    subtitle: &str,
    kind: DocumentKind,
    is_custom: bool,
    has_subparagraphs: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    let badge = if is_custom {
        "Custom"
    } else {
        short_kind_badge(kind)
    };

    div()
        .id(element_id)
        .flex_none()
        .w(px(184.0))
        .rounded(px(8.0))
        .bg(t.bg_elevated)
        .border_1()
        .border_color(t.border)
        .hover(move |s| s.border_color(t.accent.opacity(0.65)).bg(t.bg_hover))
        .cursor_pointer()
        .overflow_hidden()
        .flex()
        .flex_col()
        // Paper miniature stage
        .child(
            div()
                .relative()
                .h(px(106.0))
                .w_full()
                .bg(t.bg_canvas)
                .border_b_1()
                .border_color(t.border)
                .pt(px(12.0))
                .px_3()
                .flex()
                .items_end()
                .justify_center()
                .overflow_hidden()
                .child(render_paper_miniature(kind, has_subparagraphs, t))
                .when(is_custom, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(6.0))
                            .right(px(6.0))
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(t.accent.opacity(0.18))
                            .text_size(px(9.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.accent)
                            .child("Custom"),
                    )
                }),
        )
        // Title, subtitle, and kind caption
        .child(
            div()
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(28.0))
                        .overflow_hidden()
                        .text_size(px(11.0))
                        .line_height(px(14.0))
                        .text_color(t.text_muted)
                        .child(clamp_card_description(subtitle, 52)),
                )
                .child(
                    div()
                        .pt(px(2.0))
                        .text_size(px(10.0))
                        .text_color(if is_custom {
                            t.accent
                        } else {
                            t.text_muted.opacity(0.8)
                        })
                        .child(badge),
                ),
        )
}

/// Crisp miniature US Letter sheet illustrating the AFH 33-337 structure of each template.
fn render_paper_miniature(
    kind: DocumentKind,
    has_subparagraphs: bool,
    t: Theme,
) -> impl IntoElement {
    let ink_strong = rgba(0x1f2937b0);
    let ink_mid = rgba(0x37415166);
    let ink_light = rgba(0x6b728044);

    let line = |w: f32, h: f32, color: gpui::Rgba| div().w(px(w)).h(px(h)).rounded_full().bg(color);

    let mut sheet = div()
        .w(px(92.0))
        .h(px(94.0))
        .bg(t.paper_bg)
        .rounded_t(px(3.0))
        .border_t_1()
        .border_x_1()
        .border_color(rgba(0x00000024))
        .shadow_sm()
        .px(px(9.0))
        .pt(px(7.0))
        .flex()
        .flex_col()
        .gap(px(3.5));

    match kind {
        DocumentKind::MfrCompactNote => {
            sheet = sheet
                .pt(px(14.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .child(line(12.0, 2.5, ink_strong))
                        .child(line(56.0, 2.0, ink_mid)),
                )
                .child(line(72.0, 2.0, ink_light))
                .child(line(64.0, 2.0, ink_light))
                .child(
                    div()
                        .pt(px(6.0))
                        .w_full()
                        .flex()
                        .justify_end()
                        .child(line(26.0, 2.0, ink_strong)),
                );
        }
        DocumentKind::MfrExplanatoryNote => {
            sheet = sheet
                .pt(px(12.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(line(36.0, 2.5, ink_strong))
                        .child(line(16.0, 2.0, ink_mid)),
                )
                .child(div().h(px(2.0)))
                .child(line(72.0, 2.0, ink_light))
                .child(line(70.0, 2.0, ink_light))
                .child(line(52.0, 2.0, ink_light))
                .child(
                    div()
                        .pt(px(8.0))
                        .w_full()
                        .flex()
                        .justify_end()
                        .child(line(22.0, 2.0, ink_strong)),
                );
        }
        _ => {
            let show_from = !kind.omits_from_line();
            // Centered Air Force letterhead
            sheet = sheet
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(1.5))
                        .child(line(42.0, 2.0, ink_strong))
                        .child(line(30.0, 1.5, ink_mid)),
                )
                // Date flush right
                .child(
                    div()
                        .w_full()
                        .pt(px(2.0))
                        .flex()
                        .justify_end()
                        .child(line(18.0, 1.5, ink_mid)),
                )
                // MEMORANDUM FOR
                .child(
                    div()
                        .flex()
                        .gap(px(3.0))
                        .child(line(24.0, 1.8, ink_strong))
                        .child(line(22.0, 1.8, ink_mid)),
                );

            if kind == DocumentKind::InTurnMemo {
                sheet = sheet.child(div().pl(px(27.0)).child(line(20.0, 1.5, ink_mid)));
            }

            if show_from {
                sheet = sheet.child(
                    div()
                        .flex()
                        .gap(px(3.0))
                        .child(line(12.0, 1.8, ink_strong))
                        .child(line(24.0, 1.8, ink_mid)),
                );
            }

            // SUBJECT:
            sheet = sheet
                .child(
                    div()
                        .flex()
                        .gap(px(3.0))
                        .child(line(16.0, 1.8, ink_strong))
                        .child(line(42.0, 1.8, ink_mid)),
                )
                // Body paragraphs
                .child(div().h(px(1.0)))
                .child(line(72.0, 1.8, ink_light))
                .child(line(66.0, 1.8, ink_light));

            if has_subparagraphs {
                sheet = sheet
                    .child(div().pl(px(8.0)).child(line(56.0, 1.6, ink_light)))
                    .child(div().pl(px(8.0)).child(line(48.0, 1.6, ink_light)));
            } else {
                sheet = sheet.child(line(54.0, 1.8, ink_light));
            }

            // Signature block at ~4.5" right axis
            sheet = sheet.child(
                div()
                    .pt(px(5.0))
                    .pl(px(38.0))
                    .flex()
                    .flex_col()
                    .gap(px(1.5))
                    .child(line(28.0, 1.8, ink_strong))
                    .child(line(22.0, 1.5, ink_mid)),
            );
        }
    }

    sheet
}

/// `"Recent Documents"` clean list backed by `LocalStore`.
fn render_recent_section(
    docs: &[(MfrDocument, DocMetricsSummary, Option<String>)],
    total_docs: usize,
    query: &str,
    now: DateTime<Utc>,
    t: Theme,
    cx: &mut Context<WorkspaceView>,
) -> impl IntoElement {
    let trimmed_query = query.trim();
    let is_filtering = !trimmed_query.is_empty();

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .w_full()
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
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text_muted)
                                .child("RECENT DOCUMENTS"),
                        )
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded_full()
                                .bg(t.bg_panel)
                                .border_1()
                                .border_color(t.border)
                                .text_size(px(10.0))
                                .text_color(t.text_muted)
                                .child(if is_filtering {
                                    format!("{} of {}", docs.len(), total_docs)
                                } else {
                                    format!("{total_docs}")
                                }),
                        ),
                )
                .child(if is_filtering {
                    div()
                        .id("landing-clear-filter")
                        .px_2()
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .text_xs()
                        .text_color(t.accent)
                        .hover(move |s| s.bg(t.bg_hover))
                        .cursor_pointer()
                        .child("Clear search")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.landing.clear_search(cx);
                            cx.notify();
                        }))
                        .into_any_element()
                } else {
                    div()
                        .text_size(px(11.0))
                        .text_color(t.text_muted.opacity(0.75))
                        .child("Click any document to open")
                        .into_any_element()
                }),
        )
        .child(if docs.is_empty() {
            render_recent_empty_state(is_filtering, trimmed_query, t, cx).into_any_element()
        } else {
            let count = docs.len();
            div()
                .w_full()
                .rounded(px(8.0))
                .bg(t.bg_elevated)
                .border_1()
                .border_color(t.border)
                .overflow_hidden()
                .flex()
                .flex_col()
                .children(docs.iter().enumerate().map(|(idx, (doc, summary, file_name))| {
                    render_recent_row(doc, *summary, file_name.as_deref(), idx + 1 < count, now, t, cx)
                }))
                .into_any_element()
        })
}

fn render_recent_empty_state(
    is_filtering: bool,
    query: &str,
    t: Theme,
    cx: &mut Context<WorkspaceView>,
) -> impl IntoElement {
    div()
        .w_full()
        .py(px(40.0))
        .px_6()
        .rounded(px(8.0))
        .bg(t.bg_elevated)
        .border_1()
        .border_color(t.border)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(if is_filtering {
                    format!("No documents match \"{query}\"")
                } else {
                    "No recent documents yet".to_string()
                }),
        )
        .child(
            div()
                .text_xs()
                .text_color(t.text_muted)
                .child(if is_filtering {
                    "Try a different subject, recipient, or body keyword."
                } else {
                    "Choose a template above or open an existing .mfr file to begin."
                }),
        )
        .child(
            div()
                .pt_2()
                .child(if is_filtering {
                    div()
                        .id("landing-empty-clear")
                        .px_3()
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(t.bg_panel)
                        .border_1()
                        .border_color(t.border)
                        .text_xs()
                        .text_color(t.text_primary)
                        .hover(move |s| s.bg(t.bg_hover))
                        .cursor_pointer()
                        .child("Clear search")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.landing.clear_search(cx);
                            cx.notify();
                        }))
                        .into_any_element()
                } else {
                    div()
                        .id("landing-empty-create")
                        .px_3()
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(t.accent)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.on_accent)
                        .hover(|s| s.opacity(0.9))
                        .cursor_pointer()
                        .child("Create Blank MFR")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.create_new_document();
                            cx.notify();
                        }))
                        .into_any_element()
                }),
        )
}

fn render_recent_row(
    doc: &MfrDocument,
    summary: DocMetricsSummary,
    file_name: Option<&str>,
    show_divider: bool,
    now: DateTime<Utc>,
    t: Theme,
    cx: &mut Context<WorkspaceView>,
) -> gpui::Stateful<gpui::Div> {
    let id = doc.id;
    let group = SharedString::from(format!("landing-doc-group-{id}"));
    let subject = if doc.subject.trim().is_empty() {
        "Untitled MFR".to_string()
    } else {
        doc.subject.clone()
    };
    let updated_rel = format_relative_time(doc.updated_at, now);
    let words_pages = format!(
        "{} {} \u{00b7} {} {}",
        summary.word_count,
        if summary.word_count == 1 {
            "word"
        } else {
            "words"
        },
        summary.page_count,
        if summary.page_count == 1 {
            "page"
        } else {
            "pages"
        }
    );
    let dot_color = summary.compliance.color(t);
    let compliance_label = summary.compliance.label();
    let sep = move || {
        div()
            .flex_none()
            .text_color(t.text_muted.opacity(0.45))
            .child("\u{00b7}")
    };

    div()
        .id(SharedString::from(format!("landing-doc-{id}")))
        .group(group.clone())
        .w_full()
        .px_4()
        .py(px(11.0))
        .when(show_divider, |el| el.border_b_1().border_color(t.border))
        .hover(move |s| s.bg(t.bg_hover))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_recent_document(id);
            cx.notify();
        }))
        // Left: compliance dot + subject + kind badge + metadata
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_none().size(px(7.0)).rounded_full().bg(dot_color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text_primary)
                                        .child(subject),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(t.accent.opacity(0.11))
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.accent)
                                        .child(short_kind_badge(doc.kind)),
                                )
                                .when_some(file_name, |el, fname| {
                                    el.child(
                                        div()
                                            .flex_none()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(4.0))
                                            .bg(t.bg_panel)
                                            .border_1()
                                            .border_color(t.border)
                                            .text_size(px(10.0))
                                            .text_color(t.text_muted)
                                            .child(fname.to_string()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(px(11.0))
                                .text_color(t.text_muted)
                                .child(updated_rel)
                                .child(sep())
                                .child(words_pages)
                                .child(sep())
                                .child(
                                    div()
                                        .text_color(match summary.compliance {
                                            ComplianceStatus::Clean => t.text_muted,
                                            ComplianceStatus::Warnings(_) => t.warning,
                                            ComplianceStatus::Errors(_) => t.error,
                                        })
                                        .child(compliance_label),
                                ),
                        ),
                ),
        )
        // Right: hover quick actions (Open, Duplicate, Delete)
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .invisible()
                .group_hover(group, |s| s.visible())
                .child(
                    div()
                        .id(SharedString::from(format!("landing-open-{id}")))
                        .px_2()
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(t.accent.opacity(0.14))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.accent)
                        .hover(move |s| s.bg(t.accent).text_color(t.on_accent))
                        .cursor_pointer()
                        .child("Open")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_recent_document(id);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("landing-dup-{id}")))
                        .px_2()
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(t.bg_panel)
                        .border_1()
                        .border_color(t.border)
                        .text_xs()
                        .text_color(t.text_muted)
                        .hover(move |s| s.text_color(t.text_primary).border_color(t.accent.opacity(0.5)))
                        .cursor_pointer()
                        .child("Duplicate")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.duplicate_recent_document(id);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("landing-del-{id}")))
                        .px_2()
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(t.bg_panel)
                        .border_1()
                        .border_color(t.border)
                        .text_xs()
                        .text_color(t.text_muted)
                        .hover(move |s| s.text_color(t.error).border_color(t.error.opacity(0.5)))
                        .cursor_pointer()
                        .child("Delete")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.delete_recent_document(id);
                            cx.notify();
                        })),
                ),
        )
}

/// Truncates a template card description cleanly at a word boundary with `\u{2026}` so
/// 2-line cards never clip text mid-word or mid-sentence.
pub fn clamp_card_description(text: &str, max_chars: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= max_chars {
        return normalized;
    }
    let budget = max_chars.saturating_sub(1);
    let prefix: String = normalized.chars().take(budget).collect();
    let trimmed = match prefix.rfind(' ') {
        Some(idx) if idx > budget / 2 => prefix[..idx].trim_end_matches([',', '.', ';', ':']),
        _ => prefix.trim_end_matches([',', '.', ';', ':']),
    };
    format!("{trimmed}\u{2026}")
}

fn nav_button(id: &'static str, label: &'static str, t: Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(24.0))
        .px_2()
        .flex()
        .items_center()
        .rounded(px(5.0))
        .text_xs()
        .whitespace_nowrap()
        .text_color(t.text_muted)
        .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
        .cursor_pointer()
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use mfr_core::Paragraph;

    #[test]
    fn relative_time_formats_all_buckets() {
        let now = Utc::now();
        assert_eq!(format_relative_time(now - Duration::seconds(10), now), "Just now");
        assert_eq!(format_relative_time(now - Duration::minutes(12), now), "12m ago");
        assert_eq!(format_relative_time(now - Duration::hours(5), now), "5h ago");
        assert_eq!(format_relative_time(now - Duration::days(1), now), "Yesterday");
        assert_eq!(format_relative_time(now - Duration::days(4), now), "4d ago");
        let older = now - Duration::days(45);
        assert_eq!(
            format_relative_time(older, now),
            older.format("%d %b %Y").to_string()
        );
    }

    #[test]
    fn short_kind_badge_covers_all_variants() {
        assert_eq!(short_kind_badge(DocumentKind::MfrSeparatePage), "MFR");
        assert_eq!(
            short_kind_badge(DocumentKind::MfrExplanatoryNote),
            "Explanatory MFR"
        );
        assert_eq!(
            short_kind_badge(DocumentKind::MfrCompactNote),
            "Compact MFR"
        );
        assert_eq!(short_kind_badge(DocumentKind::OfficialMemo), "Official Memo");
        assert_eq!(short_kind_badge(DocumentKind::InTurnMemo), "IN TURN");
        assert_eq!(short_kind_badge(DocumentKind::IndorsementMemo), "Indorsement");
    }

    #[test]
    fn compute_doc_summary_reports_clean_and_errors() {
        let mut clean = MfrDocument::new_mfr("Quarterly Readiness Review");
        clean.paragraphs = vec![Paragraph::new(0, "All unit training is complete.")];
        let s = compute_doc_summary(&clean);
        assert_eq!(s.compliance, ComplianceStatus::Clean);
        assert_eq!(s.page_count, 1);
        assert!(s.word_count >= 5);

        let mut bad = MfrDocument::new_mfr("lowercase subject line");
        bad.paragraphs = vec![Paragraph::new(0, "Body text.")];
        let s_bad = compute_doc_summary(&bad);
        assert!(matches!(s_bad.compliance, ComplianceStatus::Errors(n) if n >= 1));
    }

    #[test]
    fn parse_cli_mfr_arg_detects_mfr_files_only() {
        assert_eq!(
            parse_cli_mfr_arg(["mfr-app", "--flag", "/tmp/report.mfr"]),
            Some(PathBuf::from("/tmp/report.mfr"))
        );
        assert_eq!(
            parse_cli_mfr_arg(["mfr-app", "memo.MFR.JSON"]),
            Some(PathBuf::from("memo.MFR.JSON"))
        );
        assert_eq!(parse_cli_mfr_arg(["mfr-app", "--version"]), None);
        assert_eq!(parse_cli_mfr_arg(["mfr-app", "notes.txt"]), None);
    }

    #[test]
    fn clamp_card_description_adds_clean_word_boundary_ellipsis() {
        assert_eq!(clamp_card_description("Short text", 52), "Short text");
        let long = "Standard AFH 33-337 memorandum with FROM:, Authority Line, and full 3-line signature block.";
        let clamped = clamp_card_description(long, 52);
        assert!(clamped.ends_with('\u{2026}'));
        assert!(clamped.chars().count() <= 52);
        assert!(!clamped.contains(",\u{2026}"));
    }
}
