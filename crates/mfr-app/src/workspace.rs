use gpui::{Context, Entity, FocusHandle, Focusable, Subscription, Window, div, prelude::*, px};
use mfr_core::{
    Branch, MfrDocument, PersonRecord, Rank, builtin_templates, compute_paragraph_labels,
    instantiate_template,
};
use mfr_layout::{LayoutMetrics, compute_layout_metrics};
use mfr_lint::{Diagnostic, Severity, lint_document};
use uuid::Uuid;

use crate::modals::export_sign::{ExportModalEvent, ExportSignModal, OpenExport};
use crate::theme::Theme;

/// Root minimalist GPUI workspace view.
pub struct WorkspaceView {
    pub theme: Theme,
    pub show_sidebar: bool,
    pub show_preview: bool,
    pub document: MfrDocument,
    pub cached_people: Vec<PersonRecord>,
    pub layout: LayoutMetrics,
    pub diagnostics: Vec<Diagnostic>,
    pub focus_handle: FocusHandle,
    pub export_modal: Option<Entity<ExportSignModal>>,
    export_subscription: Option<Subscription>,
}

impl WorkspaceView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let default_author = PersonRecord {
            id: Uuid::new_v4(),
            first_name: "Bestin".into(),
            middle_initial: Some("D".into()),
            last_name: "Blue".into(),
            suffix: None,
            rank: Rank::Capt,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Director of Operations".into(),
            org_symbol: "ACSC/CCS".into(),
            org_name: None,
            street_address: None,
            city_state_zip: None,
            dsn_phone: Some("493-5555".into()),
            comm_phone: None,
            email: Some("bestin.blue@us.af.mil".into()),
            is_default_author: true,
            use_count: 1,
            last_used_at: None,
        };

        let mut document = instantiate_template("mfr-meeting");
        document.signature = Some(default_author.to_signature_block(document.kind));

        let layout = compute_layout_metrics(&document);
        let diagnostics = lint_document(&document, &layout);

        Self {
            theme: Theme::dark(),
            show_sidebar: true,
            show_preview: true,
            document,
            cached_people: vec![default_author],
            layout,
            diagnostics,
            focus_handle: cx.focus_handle(),
            export_modal: None,
            export_subscription: None,
        }
    }

    pub fn recompute(&mut self) {
        self.layout = compute_layout_metrics(&self.document);
        self.diagnostics = lint_document(&self.document, &self.layout);
    }

    pub fn load_template(&mut self, template_id: &str) {
        let mut doc = instantiate_template(template_id);
        if let Some(author) = self.cached_people.iter().find(|p| p.is_default_author) {
            doc.signature = Some(author.to_signature_block(doc.kind));
        }
        self.document = doc;
        self.recompute();
    }

    /// Opens the Export modal (Cmd/Ctrl+E or the topbar Export button).
    pub fn open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_modal.is_some() {
            return;
        }
        let document = self.document.clone();
        let theme = self.theme;
        let modal = cx.new(|cx| ExportSignModal::new(document, theme, cx));
        self.export_subscription = Some(cx.subscribe_in(
            &modal,
            window,
            |this, _, event: &ExportModalEvent, window, cx| match event {
                ExportModalEvent::Close => {
                    this.export_modal = None;
                    this.export_subscription = None;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }
                ExportModalEvent::DocumentChanged(doc) => {
                    this.document = (**doc).clone();
                    this.recompute();
                    cx.notify();
                }
            },
        ));
        window.focus(&modal.focus_handle(cx), cx);
        self.export_modal = Some(modal);
        cx.notify();
    }

    fn render_topbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        div()
            .h(px(40.0))
            .w_full()
            .px_3()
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
                    .gap_2()
                    .child(
                        div()
                            .id("toggle-sidebar")
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_xs()
                            .text_color(t.text_muted)
                            .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                            .cursor_pointer()
                            .child(if self.show_sidebar { "Hide Rail" } else { "Show Rail" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_sidebar = !this.show_sidebar;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(t.text_primary)
                            .child("MFR Studio"),
                    )
                    .child(
                        div()
                            .px_2()
                            .py(px(2.0))
                            .rounded_sm()
                            .bg(t.bg_elevated)
                            .border_1()
                            .border_color(t.border)
                            .text_xs()
                            .text_color(t.accent)
                            .child(self.document.kind.display_name()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("toggle-preview")
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_xs()
                            .text_color(t.text_muted)
                            .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                            .cursor_pointer()
                            .child(if self.show_preview {
                                "Hide Preview"
                            } else {
                                "Show Preview"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_preview = !this.show_preview;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("open-export")
                            .px_3()
                            .py_1()
                            .rounded_sm()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .bg(t.accent)
                            .text_color(t.bg_app)
                            .hover(|s| s.opacity(0.85))
                            .cursor_pointer()
                            .child("Export")
                            .on_click(cx.listener(|this, _, window, cx| this.open_export(window, cx))),
                    )
                    .child(
                        div()
                            .id("toggle-theme")
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_xs()
                            .text_color(t.text_muted)
                            .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                            .cursor_pointer()
                            .child(if t.is_dark { "Light" } else { "Dark" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.theme = if this.theme.is_dark {
                                    Theme::light()
                                } else {
                                    Theme::dark()
                                };
                                cx.notify();
                            })),
                    ),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let templates = builtin_templates();

        div()
            .w(px(230.0))
            .h_full()
            .bg(t.bg_panel)
            .border_r_1()
            .border_color(t.border)
            .p_3()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(t.text_muted)
                            .pb_1()
                            .child("TEMPLATES"),
                    )
                    .children(templates.into_iter().map(|tpl| {
                        let id = tpl.id.clone();
                        div()
                            .id(gpui::SharedString::from(format!("tpl-{}", tpl.id)))
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_xs()
                            .text_color(t.text_primary)
                            .hover(move |s| s.bg(t.bg_hover))
                            .cursor_pointer()
                            .child(tpl.name)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_template(&id);
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(t.text_muted)
                            .pb_1()
                            .child("CACHED PEOPLE"),
                    )
                    .children(self.cached_people.iter().map(|person| {
                        let sig = person.to_signature_block(self.document.kind);
                        let label = format!(
                            "{} {} ({})",
                            person.rank.abbreviation(),
                            person.last_name,
                            person.org_symbol
                        );
                        div()
                            .id(gpui::SharedString::from(format!("person-{}", person.id)))
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_xs()
                            .text_color(t.text_primary)
                            .hover(move |s| s.bg(t.bg_hover))
                            .cursor_pointer()
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.document.signature = Some(sig.clone());
                                this.recompute();
                                cx.notify();
                            }))
                    })),
            )
    }

    fn render_editor(&self) -> impl IntoElement {
        let t = self.theme;
        let labels = compute_paragraph_labels(&self.document.paragraphs);

        div()
            .flex_1()
            .h_full()
            .bg(t.bg_app)
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.text_muted)
                    .child("STRUCTURED EDITOR (AFH 33-337)"),
            )
            .child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(t.bg_elevated)
                    .border_1()
                    .border_color(t.border)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.meta_row("DATE", &self.document.formatted_date()))
                    .child(self.meta_row("MEMORANDUM FOR", &self.document.memorandum_for.join(", ")))
                    .child(self.meta_row("SUBJECT", &self.document.subject)),
            )
            .child(
                div()
                    .flex_1()
                    .p_3()
                    .rounded_md()
                    .bg(t.bg_elevated)
                    .border_1()
                    .border_color(t.border)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(
                        self.document
                            .paragraphs
                            .iter()
                            .zip(labels.iter())
                            .map(|(p, lbl)| {
                                div()
                                    .pl(px((p.depth as f32) * 18.0))
                                    .flex()
                                    .gap_2()
                                    .text_sm()
                                    .text_color(t.text_primary)
                                    .child(
                                        div()
                                            .text_color(t.accent)
                                            .min_w(px(22.0))
                                            .child(lbl.text.clone()),
                                    )
                                    .child(div().flex_1().child(p.text.clone()))
                            }),
                    ),
            )
    }

    fn meta_row(&self, label: &str, value: &str) -> impl IntoElement {
        let t = self.theme;
        div()
            .flex()
            .items_center()
            .gap_3()
            .text_xs()
            .child(
                div()
                    .w(px(120.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.text_muted)
                    .child(label.to_string()),
            )
            .child(div().flex_1().text_color(t.text_primary).child(value.to_string()))
    }

    fn render_preview(&self) -> impl IntoElement {
        let t = self.theme;
        let labels = compute_paragraph_labels(&self.document.paragraphs);

        div()
            .w(px(500.0))
            .h_full()
            .bg(t.bg_panel)
            .border_l_1()
            .border_color(t.border)
            .p_5()
            .flex()
            .justify_center()
            .items_start()
            .child(
                // Scaled US Letter paper preview
                div()
                    .w(px(440.0))
                    .min_h(px(570.0))
                    .bg(t.paper_bg)
                    .text_color(t.paper_ink)
                    .rounded_xs()
                    .p(px(42.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .text_xs()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .pb_2()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child(self.document.letterhead.department_line.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .child(self.document.letterhead.organization_line.clone()),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .justify_end()
                            .child(self.document.formatted_date()),
                    )
                    .child(
                        div().child(format!(
                            "MEMORANDUM FOR  {}",
                            self.document.memorandum_for.join("  ")
                        )),
                    )
                    .when_some(self.document.from.as_ref(), |el, from| {
                        el.child(div().child(format!("FROM:  {}", from.org_symbol)))
                    })
                    .when(!self.document.subject.is_empty(), |el| {
                        el.child(div().child(format!("SUBJECT:  {}", self.document.subject)))
                    })
                    .child(
                        div()
                            .pt_1()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(self.document.paragraphs.iter().zip(labels.iter()).map(
                                |(p, lbl)| {
                                    let prefix = if lbl.text.is_empty() {
                                        String::new()
                                    } else {
                                        format!("{}  ", lbl.text)
                                    };
                                    div()
                                        .pl(px((p.depth as f32) * 14.0))
                                        .child(format!("{prefix}{}", p.text))
                                },
                            )),
                    )
                    .when_some(self.document.signature.as_ref(), |el, sig| {
                        el.child(
                            div()
                                .pt(px(36.0))
                                .pl(px(180.0))
                                .flex()
                                .flex_col()
                                .child(sig.name_line.clone())
                                .child(sig.title_or_office_line.clone()),
                        )
                    }),
            )
    }

    fn render_statusbar(&self) -> impl IntoElement {
        let t = self.theme;
        let errors = self
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();
        let warnings = self
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .count();
        let lint_color = if errors > 0 {
            t.error
        } else if warnings > 0 {
            t.warning
        } else {
            t.success
        };

        div()
            .h(px(26.0))
            .w_full()
            .px_3()
            .bg(t.bg_panel)
            .border_t_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .justify_between()
            .text_xs()
            .text_color(t.text_muted)
            .child(format!(
                "{} words · {} page(s) · {}pt Times New Roman",
                self.document.word_count(),
                self.layout.page_count,
                self.layout.font_size_pt as u32
            ))
            .child(
                div()
                    .text_color(lint_color)
                    .child(if errors == 0 && warnings == 0 {
                        "AFH 33-337: Compliant".to_string()
                    } else {
                        format!("AFH 33-337: {errors} error(s) · {warnings} warning(s)")
                    }),
            )
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        div()
            .size_full()
            .relative()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &OpenExport, window, cx| this.open_export(window, cx)))
            .bg(t.bg_app)
            .flex()
            .flex_col()
            .child(self.render_topbar(cx))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .when(self.show_sidebar, |el| el.child(self.render_sidebar(cx)))
                    .child(self.render_editor())
                    .when(self.show_preview, |el| el.child(self.render_preview())),
            )
            .child(self.render_statusbar())
            .children(self.export_modal.clone())
    }
}
