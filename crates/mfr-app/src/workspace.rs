use chrono::Utc;
use gpui::{
    Context, Entity, FocusHandle, Focusable, Subscription, Window, actions, div, prelude::*, px,
};
use mfr_core::{
    Branch, MfrDocument, PersonRecord, Rank, builtin_templates, compute_paragraph_labels,
    instantiate_template,
};
use mfr_layout::{LayoutMetrics, compute_layout_metrics};
use mfr_lint::{Diagnostic, Severity, lint_document};
use mfr_store::LocalStore;
use uuid::Uuid;

use crate::modals::people::{
    InsertTarget, PeopleModal, PeopleModalEvent, apply_person_to_document,
    has_unsaved_signature_person, person_draft_from_signature, rank_and_filter_people,
};
use crate::theme::Theme;

actions!(mfr_app, [OpenPeopleModal]);

/// Root minimalist GPUI workspace view.
pub struct WorkspaceView {
    pub theme: Theme,
    pub show_sidebar: bool,
    pub show_preview: bool,
    pub document: MfrDocument,
    pub cached_people: Vec<PersonRecord>,
    pub layout: LayoutMetrics,
    pub diagnostics: Vec<Diagnostic>,
    store: Option<LocalStore>,
    focus_handle: FocusHandle,
    people_modal: Option<Entity<PeopleModal>>,
    _people_modal_sub: Option<Subscription>,
    people_status: Option<String>,
}

impl Focusable for WorkspaceView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl WorkspaceView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let store = LocalStore::open_default().ok();
        let mut cached_people = store
            .as_ref()
            .and_then(|s| s.list_personnel().ok())
            .unwrap_or_default();

        if cached_people.is_empty() {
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
                last_used_at: Some(Utc::now()),
            };
            if let Some(s) = &store {
                let _ = s.upsert_person(&default_author);
            }
            cached_people.push(default_author);
        }

        let mut document = instantiate_template("mfr-meeting");
        if let Some(author) = cached_people
            .iter()
            .find(|p| p.is_default_author)
            .or_else(|| cached_people.first())
        {
            document.signature = Some(author.to_signature_block(document.kind));
        }

        let layout = compute_layout_metrics(&document);
        let diagnostics = lint_document(&document, &layout);

        Self {
            theme: Theme::dark(),
            show_sidebar: true,
            show_preview: true,
            document,
            cached_people,
            layout,
            diagnostics,
            store,
            focus_handle: cx.focus_handle(),
            people_modal: None,
            _people_modal_sub: None,
            people_status: None,
        }
    }

    pub fn open_people_modal(
        &mut self,
        target: InsertTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let unsaved_draft = if has_unsaved_signature_person(&self.document, &self.cached_people) {
            self.document
                .signature
                .as_ref()
                .map(|sig| person_draft_from_signature(sig, self.document.from.as_ref()))
        } else {
            None
        };
        let theme = self.theme;
        let people = self.cached_people.clone();
        let modal = cx.new(|cx| PeopleModal::new(theme, people, target, unsaved_draft, cx));
        let modal_focus = modal.read(cx).focus_handle(cx);
        let sub = cx.subscribe_in(&modal, window, |this, _modal, event, window, cx| {
            this.handle_people_modal_event(event, window, cx);
        });
        self.people_modal = Some(modal);
        self._people_modal_sub = Some(sub);
        window.focus(&modal_focus, cx);
        cx.notify();
    }

    pub fn open_save_signature_to_people(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sig) = self.document.signature.as_ref() else {
            self.open_people_modal(InsertTarget::Signature, window, cx);
            return;
        };
        let draft = person_draft_from_signature(sig, self.document.from.as_ref());
        let theme = self.theme;
        let people = self.cached_people.clone();
        let modal = cx.new(|cx| PeopleModal::open_with_draft(theme, people, draft, cx));
        let modal_focus = modal.read(cx).focus_handle(cx);
        let sub = cx.subscribe_in(&modal, window, |this, _modal, event, window, cx| {
            this.handle_people_modal_event(event, window, cx);
        });
        self.people_modal = Some(modal);
        self._people_modal_sub = Some(sub);
        window.focus(&modal_focus, cx);
        cx.notify();
    }

    fn close_people_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.people_modal = None;
        self._people_modal_sub = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn sync_people_modal(&self, cx: &mut Context<Self>) {
        if let Some(modal) = &self.people_modal {
            let people = self.cached_people.clone();
            let theme = self.theme;
            modal.update(cx, |m, cx| {
                m.sync_people(people, theme);
                cx.notify();
            });
        }
    }

    fn record_person_use(&mut self, person_id: Uuid) {
        let now = Utc::now();
        if let Some(store) = &self.store {
            let _ = store.record_person_use_at(person_id, now);
        }
        if let Some(p) = self.cached_people.iter_mut().find(|p| p.id == person_id) {
            p.use_count = p.use_count.saturating_add(1);
            p.last_used_at = Some(now);
        }
    }

    fn handle_people_modal_event(
        &mut self,
        event: &PeopleModalEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PeopleModalEvent::Close => {
                self.close_people_modal(window, cx);
            }
            PeopleModalEvent::InsertPerson { person, target } => {
                let status = apply_person_to_document(
                    &mut self.document,
                    person,
                    *target,
                    &self.cached_people,
                );
                self.record_person_use(person.id);
                self.recompute();
                self.people_status = Some(status);
                self.close_people_modal(window, cx);
            }
            PeopleModalEvent::SavePerson { person } => {
                if let Some(store) = &self.store {
                    let _ = store.upsert_person(person);
                }
                if person.is_default_author {
                    for p in &mut self.cached_people {
                        if p.id != person.id {
                            p.is_default_author = false;
                        }
                    }
                }
                if let Some(existing) = self.cached_people.iter_mut().find(|p| p.id == person.id) {
                    *existing = person.clone();
                } else {
                    self.cached_people.push(person.clone());
                }
                if let Some(sig) = &mut self.document.signature
                    && sig.person_id.is_none()
                    && sig
                        .name_line
                        .to_uppercase()
                        .starts_with(&person.uppercase_full_name())
                {
                    sig.person_id = Some(person.id);
                }
                self.sync_people_modal(cx);
                cx.notify();
            }
            PeopleModalEvent::DeletePerson { id } => {
                if let Some(store) = &self.store {
                    let _ = store.delete_person(*id);
                }
                self.cached_people.retain(|p| p.id != *id);
                self.sync_people_modal(cx);
                cx.notify();
            }
            PeopleModalEvent::SetDefaultAuthor { id } => {
                if let Some(store) = &self.store {
                    let _ = store.set_default_author(*id);
                }
                for p in &mut self.cached_people {
                    p.is_default_author = p.id == *id;
                }
                self.sync_people_modal(cx);
                cx.notify();
            }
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
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(t.text_muted)
                                    .child("CACHED PEOPLE"),
                            )
                            .child(
                                div()
                                    .id("open-people-modal-btn")
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded_sm()
                                    .bg(t.bg_elevated)
                                    .border_1()
                                    .border_color(t.border)
                                    .text_xs()
                                    .text_color(t.accent)
                                    .hover(move |s| s.bg(t.bg_hover))
                                    .cursor_pointer()
                                    .child("People ⇧⌘S")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_people_modal(InsertTarget::Signature, window, cx);
                                    })),
                            ),
                    )
                    .when(
                        has_unsaved_signature_person(&self.document, &self.cached_people),
                        |el| {
                            el.child(
                                div()
                                    .id("sidebar-save-to-people")
                                    .px_2()
                                    .py_1()
                                    .rounded_sm()
                                    .bg(t.bg_elevated)
                                    .border_1()
                                    .border_color(t.accent)
                                    .text_xs()
                                    .text_color(t.accent)
                                    .hover(move |s| s.bg(t.bg_hover))
                                    .cursor_pointer()
                                    .child("+ Save Signature to People")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_save_signature_to_people(window, cx);
                                    })),
                            )
                        },
                    )
                    .children(
                        rank_and_filter_people(&self.cached_people, "", Utc::now())
                            .into_iter()
                            .take(6)
                            .map(|person| {
                                let person_owned = person.clone();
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
                                        let status = apply_person_to_document(
                                            &mut this.document,
                                            &person_owned,
                                            InsertTarget::Signature,
                                            &this.cached_people,
                                        );
                                        this.record_person_use(person_owned.id);
                                        this.people_status = Some(status);
                                        this.recompute();
                                        cx.notify();
                                    }))
                            }),
                    ),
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(format!(
                        "{} words · {} page(s) · {}pt Times New Roman",
                        self.document.word_count(),
                        self.layout.page_count,
                        self.layout.font_size_pt as u32
                    ))
                    .when_some(self.people_status.as_ref(), |el, msg| {
                        el.child(div().text_color(t.accent).child(msg.clone()))
                    }),
            )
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
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &OpenPeopleModal, window, cx| {
                this.open_people_modal(InsertTarget::Signature, window, cx);
            }))
            .relative()
            .size_full()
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
            .when_some(self.people_modal.clone(), |el, modal| el.child(modal))
    }
}
