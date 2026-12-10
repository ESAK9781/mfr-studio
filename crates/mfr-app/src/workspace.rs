use chrono::Utc;
use gpui::{
    Context, Entity, FocusHandle, Focusable, KeyDownEvent, Subscription, Window, actions, div,
    prelude::*, px,
};
use mfr_core::{
    Branch, MfrDocument, PersonRecord, Rank, builtin_templates, compute_paragraph_labels,
};
use mfr_layout::{LayoutMetrics, RenderedDocument, layout_document};
use mfr_lint::{
    Diagnostic, DiagnosticTarget, apply_all_safe_fixes, apply_fix, lint_document, lint_summary,
};
use mfr_store::{CustomTemplate, LocalStore};
use uuid::Uuid;

use crate::diagnostics::{
    DiagnosticsAction, DiagnosticsDrawerState, render_diagnostics_drawer,
};
use crate::modals::export_sign::{ExportModalEvent, ExportSignModal, OpenExport};
use crate::modals::palette::{PaletteAction, PaletteState, render_command_palette};
use crate::modals::people::{
    InsertTarget, PeopleModal, PeopleModalEvent, apply_person_to_document,
    has_unsaved_signature_person, person_draft_from_signature, rank_and_filter_people,
};
use crate::modals::templates::{
    TemplateGalleryAction, TemplateGalleryMode, TemplateGalleryState,
    instantiate_builtin_with_author, instantiate_custom_with_author, render_template_gallery,
};
use crate::preview::{self, EditorField, PreviewState, ToggleGuides, ZoomFit, ZoomIn, ZoomOut};
use crate::theme::Theme;

actions!(
    mfr_workspace,
    [
        OpenCommandPalette,
        OpenTemplateGallery,
        OpenPeopleModal,
        ToggleDiagnosticsDrawer,
        ToggleSidebar,
        TogglePreview,
        DismissOverlay,
    ]
);

/// Currently active modal overlay in the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveModal {
    CommandPalette,
    TemplateGallery,
}

/// Root minimalist GPUI workspace view.
pub struct WorkspaceView {
    pub theme: Theme,
    pub show_sidebar: bool,
    pub show_preview: bool,
    pub show_diagnostics: bool,
    pub document: MfrDocument,
    pub cached_people: Vec<PersonRecord>,
    pub custom_templates: Vec<CustomTemplate>,
    pub store: Option<LocalStore>,
    pub layout: LayoutMetrics,
    /// Fully positioned pages (shared with PDF export); drives the live preview.
    pub rendered: RenderedDocument,
    pub diagnostics: Vec<Diagnostic>,
    pub diagnostics_state: DiagnosticsDrawerState,
    pub highlighted_target: Option<DiagnosticTarget>,
    pub active_modal: Option<ActiveModal>,
    pub palette_state: PaletteState,
    pub template_gallery_state: TemplateGalleryState,
    pub preview: PreviewState,
    /// Editor field the structured editor should focus (set by preview clicks).
    pub focused_field: Option<EditorField>,
    pub focus_handle: FocusHandle,
    pub export_modal: Option<Entity<ExportSignModal>>,
    export_subscription: Option<Subscription>,
    people_modal: Option<Entity<PeopleModal>>,
    _people_modal_sub: Option<Subscription>,
    people_status: Option<String>,
}

impl WorkspaceView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let store = LocalStore::open_default()
            .or_else(|_| LocalStore::open_in_memory())
            .ok();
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

        let custom_templates = store
            .as_ref()
            .and_then(|s| s.list_custom_templates().ok())
            .unwrap_or_default();

        let default_author = cached_people
            .iter()
            .find(|p| p.is_default_author)
            .or_else(|| cached_people.first());
        let document = instantiate_builtin_with_author("mfr-meeting", default_author);
        let rendered = layout_document(&document);
        let layout = rendered.metrics.clone();
        let diagnostics = lint_document(&document, &layout);

        Self {
            theme: Theme::dark(),
            show_sidebar: true,
            show_preview: true,
            show_diagnostics: false,
            document,
            cached_people,
            custom_templates,
            store,
            layout,
            rendered,
            diagnostics,
            diagnostics_state: DiagnosticsDrawerState::default(),
            highlighted_target: None,
            active_modal: None,
            palette_state: PaletteState::default(),
            template_gallery_state: TemplateGalleryState::default(),
            preview: PreviewState::default(),
            focused_field: None,
            focus_handle: cx.focus_handle(),
            export_modal: None,
            export_subscription: None,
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
        self.active_modal = None;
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

    pub fn default_author(&self) -> Option<&PersonRecord> {
        self.cached_people.iter().find(|p| p.is_default_author)
    }

    pub fn recompute(&mut self) {
        self.rendered = layout_document(&self.document);
        self.layout = self.rendered.metrics.clone();
        self.diagnostics = lint_document(&self.document, &self.layout);
    }

    /// Preview click-to-focus hook: records the field the structured editor should focus.
    pub fn focus_editor_field(&mut self, field: EditorField, cx: &mut Context<Self>) {
        self.focused_field = Some(field);
        cx.notify();
    }

    pub fn load_template(&mut self, template_id: &str) {
        let author = self.default_author().cloned();
        self.document = instantiate_builtin_with_author(template_id, author.as_ref());
        self.highlighted_target = None;
        self.recompute();
    }

    pub fn load_custom_template(&mut self, id: Uuid) {
        let Some(tpl) = self.custom_templates.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        let author = self.default_author().cloned();
        self.document = instantiate_custom_with_author(&tpl, author.as_ref());
        self.highlighted_target = None;
        self.recompute();
    }

    pub fn refresh_custom_templates(&mut self) {
        if let Some(store) = &self.store
            && let Ok(list) = store.list_custom_templates()
        {
            self.custom_templates = list;
        }
    }

    pub fn open_command_palette(&mut self) {
        self.palette_state.reset();
        self.active_modal = Some(ActiveModal::CommandPalette);
    }

    pub fn open_template_gallery(&mut self) {
        self.refresh_custom_templates();
        self.template_gallery_state.open_browse();
        self.active_modal = Some(ActiveModal::TemplateGallery);
    }

    pub fn open_save_as_template(&mut self) {
        self.refresh_custom_templates();
        let suggested = self.document.subject.clone();
        self.template_gallery_state.open_save(&suggested);
        self.active_modal = Some(ActiveModal::TemplateGallery);
    }

    pub fn dismiss_overlay(&mut self) {
        if self.active_modal.is_some() {
            self.active_modal = None;
        } else if self.show_diagnostics {
            self.show_diagnostics = false;
        }
    }

    /// Opens the Export modal (Cmd/Ctrl+E or the topbar Export button).
    pub fn open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_modal.is_some() {
            return;
        }
        self.active_modal = None;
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

    fn execute_palette_action(&mut self, action: PaletteAction) {
        self.active_modal = None;
        match action {
            PaletteAction::OpenTemplateGallery => {
                self.open_template_gallery();
                return;
            }
            PaletteAction::SaveAsTemplate => {
                self.open_save_as_template();
                return;
            }
            PaletteAction::LoadBuiltinTemplate(id) => {
                self.load_template(&id);
                return;
            }
            PaletteAction::SetDocumentKind(kind) => {
                let author = self.default_author().cloned();
                self.document.set_document_kind(kind, author.as_ref());
            }
            PaletteAction::SetLetterheadMode(mode) => {
                self.document.letterhead.mode = mode;
            }
            PaletteAction::ToggleSeal => {
                self.document.letterhead.show_seal = !self.document.letterhead.show_seal;
            }
            PaletteAction::ToggleAutoMargins => {
                self.document.auto_margins = !self.document.auto_margins;
            }
            PaletteAction::ToggleAutoFitFont => {
                self.document.auto_fit_font = !self.document.auto_fit_font;
            }
            PaletteAction::ToggleTwoPageNumbers => {
                self.document.show_page_numbers_on_two_page =
                    !self.document.show_page_numbers_on_two_page;
            }
            PaletteAction::ToggleAuthorityLine => {
                if self.document.authority_line.is_some() {
                    self.document.authority_line = None;
                } else {
                    self.document.authority_line = Some("FOR THE COMMANDER".to_string());
                }
            }
            PaletteAction::ToggleElectronicSignedStamp => {
                if let Some(sig) = &mut self.document.signature {
                    sig.electronic_signed_stamp = !sig.electronic_signed_stamp;
                }
            }
            PaletteAction::SetDateFormat(fmt) => {
                self.document.date_format = fmt;
            }
            PaletteAction::ApplyFix(fix) => {
                apply_fix(&mut self.document, &fix);
            }
            PaletteAction::FixAllSafe => {
                apply_all_safe_fixes(&mut self.document, &self.layout);
            }
            PaletteAction::ToggleDiagnosticsDrawer => {
                self.show_diagnostics = !self.show_diagnostics;
                return;
            }
            PaletteAction::ToggleSidebar => {
                self.show_sidebar = !self.show_sidebar;
                return;
            }
            PaletteAction::TogglePreview => {
                self.show_preview = !self.show_preview;
                return;
            }
            PaletteAction::ToggleFocusMode => {
                if self.show_sidebar || self.show_preview {
                    self.show_sidebar = false;
                    self.show_preview = false;
                } else {
                    self.show_sidebar = true;
                    self.show_preview = true;
                }
                return;
            }
            PaletteAction::ToggleTheme => {
                self.theme = if self.theme.is_dark {
                    Theme::light()
                } else {
                    Theme::dark()
                };
                return;
            }
        }
        self.recompute();
    }

    fn handle_template_gallery_action(&mut self, action: TemplateGalleryAction) {
        match action {
            TemplateGalleryAction::InstantiateBuiltin(id) => {
                self.load_template(&id);
                self.active_modal = None;
            }
            TemplateGalleryAction::InstantiateCustom(id) => {
                self.load_custom_template(id);
                self.active_modal = None;
            }
            TemplateGalleryAction::DeleteCustom(id) => {
                if let Some(store) = &self.store {
                    let _ = store.delete_custom_template(id);
                }
                self.refresh_custom_templates();
            }
            TemplateGalleryAction::SaveCurrent { name, description } => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    self.template_gallery_state.status_message =
                        Some("Please enter a template name before saving.".to_string());
                    return;
                }
                if let Some(store) = &self.store {
                    match store.save_custom_template(trimmed, description.trim(), &self.document) {
                        Ok(_) => {
                            self.refresh_custom_templates();
                            self.template_gallery_state.open_browse();
                        }
                        Err(err) => {
                            self.template_gallery_state.status_message =
                                Some(format!("Could not save template: {err}"));
                        }
                    }
                }
            }
            TemplateGalleryAction::SwitchMode(mode) => match mode {
                TemplateGalleryMode::Browse => self.template_gallery_state.open_browse(),
                TemplateGalleryMode::SaveCurrent => {
                    let suggested = self.document.subject.clone();
                    self.template_gallery_state.open_save(&suggested);
                }
            },
            TemplateGalleryAction::FocusSaveField(field) => {
                self.template_gallery_state.save_field = field;
            }
            TemplateGalleryAction::Dismiss => {
                self.active_modal = None;
            }
        }
    }

    fn handle_diagnostics_action(&mut self, action: DiagnosticsAction) {
        match action {
            DiagnosticsAction::JumpToTarget(target) => {
                self.highlighted_target = Some(target);
            }
            DiagnosticsAction::ApplyFix(fix) => {
                apply_fix(&mut self.document, &fix);
                self.recompute();
            }
            DiagnosticsAction::FixAllSafe => {
                if apply_all_safe_fixes(&mut self.document, &self.layout) > 0 {
                    self.recompute();
                }
            }
            DiagnosticsAction::SetFilter(filter) => {
                self.diagnostics_state.filter = filter;
            }
            DiagnosticsAction::Close => {
                self.show_diagnostics = false;
            }
        }
    }

    fn handle_modal_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(modal) = self.active_modal else {
            return;
        };

        let ks = &event.keystroke;
        if ks.modifiers.platform || ks.modifiers.control {
            return;
        }

        match ks.key.as_str() {
            "escape" => {
                self.active_modal = None;
                cx.notify();
            }
            "up" => {
                match modal {
                    ActiveModal::CommandPalette => {
                        let total = self.palette_state.filtered_commands().len();
                        self.palette_state.move_selection(-1, total);
                    }
                    ActiveModal::TemplateGallery => {
                        if self.template_gallery_state.mode == TemplateGalleryMode::Browse {
                            let total = self
                                .template_gallery_state
                                .filtered_entries(&self.custom_templates)
                                .len();
                            self.template_gallery_state.move_selection(-1, total);
                        }
                    }
                }
                cx.notify();
            }
            "down" => {
                match modal {
                    ActiveModal::CommandPalette => {
                        let total = self.palette_state.filtered_commands().len();
                        self.palette_state.move_selection(1, total);
                    }
                    ActiveModal::TemplateGallery => {
                        if self.template_gallery_state.mode == TemplateGalleryMode::Browse {
                            let total = self
                                .template_gallery_state
                                .filtered_entries(&self.custom_templates)
                                .len();
                            self.template_gallery_state.move_selection(1, total);
                        }
                    }
                }
                cx.notify();
            }
            "enter" => {
                match modal {
                    ActiveModal::CommandPalette => {
                        if let Some(action) = self.palette_state.selected_action() {
                            self.execute_palette_action(action);
                        }
                    }
                    ActiveModal::TemplateGallery => match self.template_gallery_state.mode {
                        TemplateGalleryMode::Browse => {
                            if let Some(action) = self
                                .template_gallery_state
                                .selected_instantiate_action(&self.custom_templates)
                            {
                                self.handle_template_gallery_action(action);
                            }
                        }
                        TemplateGalleryMode::SaveCurrent => {
                            let name = self.template_gallery_state.save_name.clone();
                            let description = self.template_gallery_state.save_description.clone();
                            self.handle_template_gallery_action(
                                TemplateGalleryAction::SaveCurrent { name, description },
                            );
                        }
                    },
                }
                cx.notify();
            }
            "tab" => {
                if modal == ActiveModal::TemplateGallery
                    && self.template_gallery_state.mode == TemplateGalleryMode::SaveCurrent
                {
                    self.template_gallery_state.toggle_save_field();
                    cx.notify();
                }
            }
            "backspace" => {
                match modal {
                    ActiveModal::CommandPalette => self.palette_state.backspace(),
                    ActiveModal::TemplateGallery => self.template_gallery_state.backspace(),
                }
                cx.notify();
            }
            _ => {
                if !ks.modifiers.alt
                    && let Some(text) = ks.key_char.as_deref()
                {
                    match modal {
                        ActiveModal::CommandPalette => self.palette_state.push_str(text),
                        ActiveModal::TemplateGallery => self.template_gallery_state.push_str(text),
                    }
                    cx.notify();
                }
            }
        }
    }

    fn is_header_highlighted(&self, field: &str) -> bool {
        matches!(
            &self.highlighted_target,
            Some(DiagnosticTarget::Header(h)) if h.eq_ignore_ascii_case(field)
        )
    }

    fn is_paragraph_highlighted(&self, id: Uuid) -> bool {
        matches!(&self.highlighted_target, Some(DiagnosticTarget::Paragraph(pid)) if *pid == id)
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
                            .id("open-templates-btn")
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_xs()
                            .text_color(t.text_muted)
                            .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                            .cursor_pointer()
                            .child("Templates")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_template_gallery();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("open-palette-btn")
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .bg(t.bg_elevated)
                            .border_1()
                            .border_color(t.border)
                            .text_xs()
                            .text_color(t.text_muted)
                            .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                            .cursor_pointer()
                            .child("Commands (Cmd+K)")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_command_palette();
                                cx.notify();
                            })),
                    )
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
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(t.text_muted)
                                    .child("TEMPLATES"),
                            )
                            .child(
                                div()
                                    .id("sidebar-template-gallery")
                                    .text_xs()
                                    .text_color(t.accent)
                                    .cursor_pointer()
                                    .child("Gallery...")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_template_gallery();
                                        cx.notify();
                                    })),
                            ),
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
                    .child(self.meta_row(
                        "DATE",
                        &self.document.formatted_date(),
                        self.is_header_highlighted("DATE"),
                    ))
                    .child(self.meta_row(
                        "MEMORANDUM FOR",
                        &self.document.memorandum_for.join(", "),
                        self.is_header_highlighted("MEMORANDUM FOR"),
                    ))
                    .when_some(self.document.from.as_ref(), |el, from| {
                        el.child(self.meta_row(
                            "FROM",
                            &from.org_symbol,
                            self.is_header_highlighted("FROM"),
                        ))
                    })
                    .child(self.meta_row(
                        "SUBJECT",
                        &self.document.subject,
                        self.is_header_highlighted("SUBJECT"),
                    )),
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
                                let highlighted = self.is_paragraph_highlighted(p.id);
                                div()
                                    .pl(px((p.depth as f32) * 18.0))
                                    .px_2()
                                    .py(px(2.0))
                                    .rounded_sm()
                                    .when(highlighted, |row| {
                                        row.bg(t.bg_hover)
                                            .border_l_2()
                                            .border_color(t.accent)
                                    })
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

    fn meta_row(&self, label: &str, value: &str, highlighted: bool) -> impl IntoElement {
        let t = self.theme;
        div()
            .px_2()
            .py(px(2.0))
            .rounded_sm()
            .when(highlighted, |row| {
                row.bg(t.bg_hover).border_l_2().border_color(t.accent)
            })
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

    fn render_statusbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let summary = lint_summary(&self.diagnostics);
        let lint_color = if summary.errors > 0 {
            t.error
        } else if summary.warnings > 0 {
            t.warning
        } else {
            t.success
        };
        let pill_text = if summary.is_clean() {
            "AFH 33-337: Compliant".to_string()
        } else {
            format!("AFH 33-337: {summary}")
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
                    .id("statusbar-diagnostics-pill")
                    .px_2()
                    .py(px(1.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .text_color(lint_color)
                    .when(self.show_diagnostics, |el| el.bg(t.bg_hover))
                    .hover(move |s| s.bg(t.bg_hover))
                    .child(pill_text)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_diagnostics = !this.show_diagnostics;
                        cx.notify();
                    })),
            )
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let active_modal = self.active_modal;

        div()
            .id("workspace-root")
            .relative()
            .size_full()
            .bg(t.bg_app)
            .flex()
            .flex_col()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &OpenPeopleModal, window, cx| {
                this.open_people_modal(InsertTarget::Signature, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| {
                this.preview.zoom_in(preview::pane_width_px(window));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| {
                this.preview.zoom_out(preview::pane_width_px(window));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomFit, _, cx| {
                this.preview.zoom = preview::Zoom::Fit;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleGuides, _, cx| {
                this.preview.show_guides = !this.preview.show_guides;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenExport, window, cx| this.open_export(window, cx)))
            .on_action(cx.listener(|this, _: &OpenCommandPalette, _, cx| {
                this.open_command_palette();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenTemplateGallery, _, cx| {
                this.open_template_gallery();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleDiagnosticsDrawer, _, cx| {
                this.show_diagnostics = !this.show_diagnostics;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.show_sidebar = !this.show_sidebar;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TogglePreview, _, cx| {
                this.show_preview = !this.show_preview;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, _, cx| {
                this.dismiss_overlay();
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.handle_modal_key_down(event, cx);
            }))
            .child(self.render_topbar(cx))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .when(self.show_sidebar, |el| el.child(self.render_sidebar(cx)))
                    .child(self.render_editor())
                    .when(self.show_preview, |el| {
                        el.child(preview::render_preview(self, window, cx))
                    }),
            )
            .when(self.show_diagnostics, |el| {
                el.child(render_diagnostics_drawer(
                    &self.diagnostics_state,
                    &self.diagnostics,
                    &self.document,
                    t,
                    |this, action, cx| {
                        this.handle_diagnostics_action(action);
                        cx.notify();
                    },
                    cx,
                ))
            })
            .child(self.render_statusbar(cx))
            .when(active_modal == Some(ActiveModal::CommandPalette), |el| {
                el.child(render_command_palette(
                    &self.palette_state,
                    t,
                    |this, cx| {
                        this.active_modal = None;
                        cx.notify();
                    },
                    |this, action, cx| {
                        this.execute_palette_action(action);
                        cx.notify();
                    },
                    cx,
                ))
            })
            .when(active_modal == Some(ActiveModal::TemplateGallery), |el| {
                el.child(render_template_gallery(
                    &self.template_gallery_state,
                    &self.custom_templates,
                    t,
                    |this, action, cx| {
                        this.handle_template_gallery_action(action);
                        cx.notify();
                    },
                    cx,
                ))
            })
            .children(self.export_modal.clone())
            .when_some(self.people_modal.clone(), |el, modal| el.child(modal))
    }
}

impl Focusable for WorkspaceView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
