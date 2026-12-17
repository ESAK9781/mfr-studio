use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{Context, Entity, FontWeight, SharedString, Subscription, div, prelude::*, px};
use mfr_core::{
    MfrDocument, PersonRecord, TemplateSpec, builtin_templates, expand_template_variables, fill_unresolved_author_placeholders,
    instantiate_template,
};
use mfr_store::CustomTemplate;
use uuid::Uuid;

use crate::modals::palette::fuzzy_score;
use crate::text_input::{InputColors, TextInput, TextInputEvent};
use crate::theme::{Theme, format_shortcut, render_footer_hint, render_keycap};

/// Which sub-mode of the Template Gallery is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TemplateGalleryMode {
    #[default]
    Browse,
    SaveCurrent,
}

/// Focused text field when saving the current document as a custom template.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SaveField {
    #[default]
    Name,
    Description,
}

/// Unified entry displayed in the Template Gallery list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateEntry {
    Builtin(TemplateSpec),
    Custom {
        id: Uuid,
        name: String,
        description: String,
        kind_label: &'static str,
    },
}

impl TemplateEntry {
    pub fn name(&self) -> &str {
        match self {
            Self::Builtin(spec) => &spec.name,
            Self::Custom { name, .. } => name,
        }
    }

    pub fn description(&self) -> &str {
        match self {
            Self::Builtin(spec) => &spec.description,
            Self::Custom { description, .. } => description,
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Builtin(spec) => spec.kind.display_name(),
            Self::Custom { kind_label, .. } => kind_label,
        }
    }

    pub fn is_custom(&self) -> bool {
        matches!(self, Self::Custom { .. })
    }
}

/// Actions emitted by the Template Gallery UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateGalleryAction {
    InstantiateBuiltin(String),
    InstantiateCustom(Uuid),
    DeleteCustom(Uuid),
    SaveCurrent { name: String, description: String },
    SwitchMode(TemplateGalleryMode),
    #[allow(dead_code)]
    FocusSaveField(SaveField),
    Dismiss,
}

/// Lazily initialized GPUI [`TextInput`] handles owned by [`TemplateGalleryState`]
/// so `Cmd+V` paste, `Cmd+A` select-all, and native caret editing work inside the modal
/// without requiring callers to change their view signature.
struct GalleryInputs {
    search: Entity<TextInput>,
    save_name: Entity<TextInput>,
    save_description: Entity<TextInput>,
    _subs: Vec<Subscription>,
}

/// Interactive state for the `Cmd/Ctrl+N` Template Gallery modal.
pub struct TemplateGalleryState {
    pub mode: TemplateGalleryMode,
    pub query: String,
    pub selected_index: usize,
    pub save_name: String,
    pub save_description: String,
    pub save_field: SaveField,
    pub status_message: Option<String>,
    inputs: RefCell<Option<GalleryInputs>>,
    live_query: Rc<RefCell<String>>,
    live_selected: Rc<Cell<usize>>,
    live_save_name: Rc<RefCell<String>>,
    live_save_desc: Rc<RefCell<String>>,
    total_entries: Rc<Cell<usize>>,
    selected_action: Rc<RefCell<Option<TemplateGalleryAction>>>,
    sync_inputs: Cell<bool>,
}

impl Default for TemplateGalleryState {
    fn default() -> Self {
        Self {
            mode: TemplateGalleryMode::default(),
            query: String::new(),
            selected_index: 0,
            save_name: String::new(),
            save_description: String::new(),
            save_field: SaveField::default(),
            status_message: None,
            inputs: RefCell::new(None),
            live_query: Rc::new(RefCell::new(String::new())),
            live_selected: Rc::new(Cell::new(0)),
            live_save_name: Rc::new(RefCell::new(String::new())),
            live_save_desc: Rc::new(RefCell::new(String::new())),
            total_entries: Rc::new(Cell::new(0)),
            selected_action: Rc::new(RefCell::new(None)),
            sync_inputs: Cell::new(true),
        }
    }
}

impl Clone for TemplateGalleryState {
    fn clone(&self) -> Self {
        Self {
            mode: self.mode,
            query: self.query.clone(),
            selected_index: self.selected_index,
            save_name: self.save_name.clone(),
            save_description: self.save_description.clone(),
            save_field: self.save_field,
            status_message: self.status_message.clone(),
            inputs: RefCell::new(None),
            live_query: Rc::new(RefCell::new(self.live_query.borrow().clone())),
            live_selected: Rc::new(Cell::new(self.live_selected.get())),
            live_save_name: Rc::new(RefCell::new(self.live_save_name.borrow().clone())),
            live_save_desc: Rc::new(RefCell::new(self.live_save_desc.borrow().clone())),
            total_entries: Rc::new(Cell::new(self.total_entries.get())),
            selected_action: Rc::new(RefCell::new(self.selected_action.borrow().clone())),
            sync_inputs: Cell::new(true),
        }
    }
}

impl TemplateGalleryState {
    pub fn open_browse(&mut self) {
        self.mode = TemplateGalleryMode::Browse;
        self.query.clear();
        self.selected_index = 0;
        self.status_message = None;
        self.live_query.borrow_mut().clear();
        self.live_selected.set(0);
        self.sync_inputs.set(true);
    }

    pub fn open_save(&mut self, suggested_name: &str) {
        self.mode = TemplateGalleryMode::SaveCurrent;
        self.save_name = if suggested_name.trim().is_empty() {
            "Custom MFR Template".to_string()
        } else {
            suggested_name.trim().to_string()
        };
        self.save_description.clear();
        self.save_field = SaveField::Name;
        self.status_message = None;
        *self.live_save_name.borrow_mut() = self.save_name.clone();
        self.live_save_desc.borrow_mut().clear();
        self.sync_inputs.set(true);
    }

    pub fn push_str(&mut self, text: &str) {
        let filtered: String = text.chars().filter(|c| !c.is_control()).collect();
        if filtered.is_empty() {
            return;
        }
        self.status_message = None;
        match self.mode {
            TemplateGalleryMode::Browse => {
                self.query.push_str(&filtered);
                self.selected_index = 0;
                *self.live_query.borrow_mut() = self.query.clone();
                self.live_selected.set(0);
            }
            TemplateGalleryMode::SaveCurrent => match self.save_field {
                SaveField::Name => {
                    self.save_name.push_str(&filtered);
                    *self.live_save_name.borrow_mut() = self.save_name.clone();
                }
                SaveField::Description => {
                    self.save_description.push_str(&filtered);
                    *self.live_save_desc.borrow_mut() = self.save_description.clone();
                }
            },
        }
        self.sync_inputs.set(true);
    }

    pub fn backspace(&mut self) {
        self.status_message = None;
        match self.mode {
            TemplateGalleryMode::Browse => {
                self.query.pop();
                self.selected_index = 0;
                *self.live_query.borrow_mut() = self.query.clone();
                self.live_selected.set(0);
            }
            TemplateGalleryMode::SaveCurrent => match self.save_field {
                SaveField::Name => {
                    self.save_name.pop();
                    *self.live_save_name.borrow_mut() = self.save_name.clone();
                }
                SaveField::Description => {
                    self.save_description.pop();
                    *self.live_save_desc.borrow_mut() = self.save_description.clone();
                }
            },
        }
        self.sync_inputs.set(true);
    }

    pub fn toggle_save_field(&mut self) {
        self.save_field = match self.save_field {
            SaveField::Name => SaveField::Description,
            SaveField::Description => SaveField::Name,
        };
    }

    pub fn move_selection(&mut self, delta: isize, total: usize) {
        if total == 0 {
            self.selected_index = 0;
            self.live_selected.set(0);
            return;
        }
        let current = self.live_selected.get().min(total - 1) as isize;
        let next = (current + delta).rem_euclid(total as isize) as usize;
        self.selected_index = next;
        self.live_selected.set(next);
    }

    pub fn filtered_entries(&self, custom_templates: &[CustomTemplate]) -> Vec<TemplateEntry> {
        let q = self.live_query.borrow();
        let query = if q.is_empty() && !self.query.is_empty() {
            self.query.as_str()
        } else {
            q.as_str()
        };
        filter_templates(query, custom_templates)
    }

    pub fn selected_instantiate_action(
        &self,
        custom_templates: &[CustomTemplate],
    ) -> Option<TemplateGalleryAction> {
        let entries = self.filtered_entries(custom_templates);
        let idx = self
            .live_selected
            .get()
            .min(entries.len().saturating_sub(1));
        let entry = entries.get(idx)?;
        Some(match entry {
            TemplateEntry::Builtin(spec) => {
                TemplateGalleryAction::InstantiateBuiltin(spec.id.clone())
            }
            TemplateEntry::Custom { id, .. } => TemplateGalleryAction::InstantiateCustom(*id),
        })
    }

    fn ensure_inputs<V: 'static>(
        &self,
        theme: Theme,
        on_action: &(impl Fn(&mut V, TemplateGalleryAction, &mut Context<V>) + Clone + 'static),
        cx: &mut Context<V>,
    ) -> (Entity<TextInput>, Entity<TextInput>, Entity<TextInput>) {
        let colors = InputColors {
            placeholder: theme.text_muted.opacity(0.65),
            cursor: theme.accent,
            selection: theme.accent.opacity(0.28),
        };

        let mut slot = self.inputs.borrow_mut();
        if slot.is_none() {
            let initial_query = self.live_query.borrow().clone();
            let initial_name = self.live_save_name.borrow().clone();
            let initial_desc = self.live_save_desc.borrow().clone();

            let search = cx.new(|cx| {
                let mut inp = TextInput::new(initial_query, cx)
                    .placeholder("Filter templates by name, type, or purpose...");
                inp.set_colors(colors, cx);
                inp
            });
            let save_name = cx.new(|cx| {
                let mut inp = TextInput::new(initial_name, cx)
                    .placeholder("Enter template name...");
                inp.set_colors(colors, cx);
                inp
            });
            let save_description = cx.new(|cx| {
                let mut inp = TextInput::new(initial_desc, cx)
                    .placeholder("Brief summary of when to use this template...");
                inp.set_colors(colors, cx);
                inp
            });

            let live_query = self.live_query.clone();
            let live_selected = self.live_selected.clone();
            let total_entries = self.total_entries.clone();
            let selected_action = self.selected_action.clone();
            let on_enter = on_action.clone();
            let sub_search = cx.subscribe(&search, move |this, input, event: &TextInputEvent, cx| {
                match event {
                    TextInputEvent::Changed => {
                        *live_query.borrow_mut() = input.read(cx).text().to_string();
                        live_selected.set(0);
                        cx.notify();
                    }
                    TextInputEvent::NavigateUp => {
                        let total = total_entries.get();
                        if total > 0 {
                            let cur = live_selected.get().min(total - 1) as isize;
                            live_selected.set((cur - 1).rem_euclid(total as isize) as usize);
                            cx.notify();
                        }
                    }
                    TextInputEvent::NavigateDown => {
                        let total = total_entries.get();
                        if total > 0 {
                            let cur = live_selected.get().min(total - 1) as isize;
                            live_selected.set((cur + 1).rem_euclid(total as isize) as usize);
                            cx.notify();
                        }
                    }
                    TextInputEvent::Enter => {
                        if let Some(action) = selected_action.borrow().clone() {
                            on_enter(this, action, cx);
                        }
                    }
                    _ => {}
                }
            });

            let live_save_name = self.live_save_name.clone();
            let live_save_desc_for_name = self.live_save_desc.clone();
            let on_save_from_name = on_action.clone();
            let sub_name = cx.subscribe(
                &save_name,
                move |this, input, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed => {
                        *live_save_name.borrow_mut() = input.read(cx).text().to_string();
                        cx.notify();
                    }
                    TextInputEvent::Enter => {
                        let name = input.read(cx).text().to_string();
                        let description = live_save_desc_for_name.borrow().clone();
                        on_save_from_name(
                            this,
                            TemplateGalleryAction::SaveCurrent { name, description },
                            cx,
                        );
                    }
                    _ => {}
                },
            );

            let live_save_desc = self.live_save_desc.clone();
            let live_save_name_for_desc = self.live_save_name.clone();
            let on_save_from_desc = on_action.clone();
            let sub_desc = cx.subscribe(
                &save_description,
                move |this, input, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed => {
                        *live_save_desc.borrow_mut() = input.read(cx).text().to_string();
                        cx.notify();
                    }
                    TextInputEvent::Enter => {
                        let name = live_save_name_for_desc.borrow().clone();
                        let description = input.read(cx).text().to_string();
                        on_save_from_desc(
                            this,
                            TemplateGalleryAction::SaveCurrent { name, description },
                            cx,
                        );
                    }
                    _ => {}
                },
            );

            *slot = Some(GalleryInputs {
                search,
                save_name,
                save_description,
                _subs: vec![sub_search, sub_name, sub_desc],
            });
            self.sync_inputs.set(false);
        }

        let inputs = slot.as_ref().expect("gallery inputs initialized");
        let search = inputs.search.clone();
        let save_name = inputs.save_name.clone();
        let save_description = inputs.save_description.clone();
        drop(slot);

        search.update(cx, |inp, cx| inp.set_colors(colors, cx));
        save_name.update(cx, |inp, cx| inp.set_colors(colors, cx));
        save_description.update(cx, |inp, cx| inp.set_colors(colors, cx));

        if self.sync_inputs.replace(false) {
            let q = self.live_query.borrow().clone();
            let n = self.live_save_name.borrow().clone();
            let d = self.live_save_desc.borrow().clone();
            if search.read(cx).text() != q {
                search.update(cx, |inp, cx| inp.set_text(q, cx));
            }
            if save_name.read(cx).text() != n {
                save_name.update(cx, |inp, cx| inp.set_text(n, cx));
            }
            if save_description.read(cx).text() != d {
                save_description.update(cx, |inp, cx| inp.set_text(d, cx));
            }
        }

        (search, save_name, save_description)
    }
}

/// Filters built-in and custom templates against `query`.
///
/// Custom templates appear first when the query is empty so user-saved templates are
/// immediately reachable; otherwise all matches are ranked by fuzzy score.
pub fn filter_templates(query: &str, custom_templates: &[CustomTemplate]) -> Vec<TemplateEntry> {
    let mut all = Vec::with_capacity(custom_templates.len() + 10);
    for tpl in custom_templates {
        all.push(TemplateEntry::Custom {
            id: tpl.id,
            name: tpl.name.clone(),
            description: tpl.description.clone(),
            kind_label: tpl.document.kind.display_name(),
        });
    }
    for spec in builtin_templates() {
        all.push(TemplateEntry::Builtin(spec));
    }

    let q = query.trim();
    if q.is_empty() {
        return all;
    }

    let mut scored: Vec<(i32, usize, TemplateEntry)> = all
        .into_iter()
        .enumerate()
        .filter_map(|(idx, entry)| {
            let title_score = fuzzy_score(q, entry.name()).map(|s| s + 40);
            let combined = format!(
                "{} {} {}",
                entry.name(),
                entry.description(),
                entry.kind_label()
            );
            let combined_score = fuzzy_score(q, &combined);
            let best = match (title_score, combined_score) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }?;
            Some((best, idx, entry))
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, entry)| entry).collect()
}

/// Instantiates a built-in template, expands `{{...}}` placeholders, and applies
/// the default author's signature block if available.
pub fn instantiate_builtin_with_author(
    template_id: &str,
    default_author: Option<&PersonRecord>,
) -> MfrDocument {
    let mut doc = instantiate_template(template_id);
    if let Some(author) = default_author {
        doc.signature = Some(author.to_signature_block(doc.kind));
        if let Some(from) = &doc.from
            && from.org_symbol.trim().eq_ignore_ascii_case("ORG/SYMBOL")
        {
            doc.from = Some(author.to_origin_address());
        }
    }
    expand_template_variables(&mut doc, default_author);
    fill_unresolved_author_placeholders(&mut doc);
    doc
}

/// Instantiates a saved custom template, expands `{{...}}` placeholders, and fills
/// the default author's signature block if the template did not pin one.
pub fn instantiate_custom_with_author(
    template: &CustomTemplate,
    default_author: Option<&PersonRecord>,
) -> MfrDocument {
    let mut doc = template.instantiate();
    if doc.signature.is_none()
        && let Some(author) = default_author
    {
        doc.signature = Some(author.to_signature_block(doc.kind));
    }
    expand_template_variables(&mut doc, default_author);
    fill_unresolved_author_placeholders(&mut doc);
    doc
}

/// Renders the `Cmd/Ctrl+N` Template Gallery modal.
pub fn render_template_gallery<V: 'static>(
    state: &TemplateGalleryState,
    custom_templates: &[CustomTemplate],
    theme: Theme,
    on_action: impl Fn(&mut V, TemplateGalleryAction, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let (search_input, save_name_input, save_desc_input) =
        state.ensure_inputs(theme, &on_action, cx);
    let entries = state.filtered_entries(custom_templates);
    let selected = state
        .live_selected
        .get()
        .min(entries.len().saturating_sub(1));
    state.total_entries.set(entries.len());
    *state.selected_action.borrow_mut() = entries.get(selected).map(|entry| match entry {
        TemplateEntry::Builtin(spec) => TemplateGalleryAction::InstantiateBuiltin(spec.id.clone()),
        TemplateEntry::Custom { id, .. } => TemplateGalleryAction::InstantiateCustom(*id),
    });

    let is_browse = state.mode == TemplateGalleryMode::Browse;
    let dismiss_cb = on_action.clone();
    let dismiss_esc = on_action.clone();
    let switch_browse = on_action.clone();
    let switch_save = on_action.clone();

    div()
        .id("template-gallery-backdrop")
        .absolute()
        .inset_0()
        .p(px(20.0))
        .bg(theme.backdrop())
        .flex()
        .justify_center()
        .items_center()
        .on_click(cx.listener(move |this, _, _, cx| {
            dismiss_cb(this, TemplateGalleryAction::Dismiss, cx);
        }))
        .child(
            div()
                .id("template-gallery-dialog")
                .w(px(640.0))
                .max_w_full()
                .when(is_browse, |el| el.h(px(520.0)))
                .max_h_full()
                .bg(theme.bg_elevated)
                .border_1()
                .border_color(theme.border_strong())
                .rounded_lg()
                .shadow_lg()
                .flex()
                .flex_col()
                .overflow_hidden()
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                })
                // Header + segmented mode switcher
                .child(
                    div()
                        .px_4()
                        .py(px(10.0))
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
                                .gap_3()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.text_primary)
                                        .child("Template Gallery"),
                                )
                                .child(
                                    div()
                                        .p(px(2.0))
                                        .rounded_md()
                                        .bg(theme.bg_input)
                                        .border_1()
                                        .border_color(theme.border_subtle())
                                        .flex()
                                        .items_center()
                                        .gap(px(2.0))
                                        .child(
                                            div()
                                                .id("tpl-tab-browse")
                                                .px(px(10.0))
                                                .py(px(3.0))
                                                .rounded_sm()
                                                .text_xs()
                                                .font_weight(if is_browse {
                                                    FontWeight::MEDIUM
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .cursor_pointer()
                                                .bg(if is_browse {
                                                    theme.bg_elevated
                                                } else {
                                                    theme.bg_input
                                                })
                                                .text_color(if is_browse {
                                                    theme.text_primary
                                                } else {
                                                    theme.text_muted
                                                })
                                                .hover(move |s| s.text_color(theme.text_primary))
                                                .child("Browse")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    switch_browse(
                                                        this,
                                                        TemplateGalleryAction::SwitchMode(
                                                            TemplateGalleryMode::Browse,
                                                        ),
                                                        cx,
                                                    );
                                                })),
                                        )
                                        .child(
                                            div()
                                                .id("tpl-tab-save")
                                                .px(px(10.0))
                                                .py(px(3.0))
                                                .rounded_sm()
                                                .text_xs()
                                                .font_weight(if !is_browse {
                                                    FontWeight::MEDIUM
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .cursor_pointer()
                                                .bg(if !is_browse {
                                                    theme.bg_elevated
                                                } else {
                                                    theme.bg_input
                                                })
                                                .text_color(if !is_browse {
                                                    theme.accent
                                                } else {
                                                    theme.text_muted
                                                })
                                                .hover(move |s| s.text_color(theme.text_primary))
                                                .child("+ Save Current")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    switch_save(
                                                        this,
                                                        TemplateGalleryAction::SwitchMode(
                                                            TemplateGalleryMode::SaveCurrent,
                                                        ),
                                                        cx,
                                                    );
                                                })),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("tpl-esc-btn")
                                .cursor_pointer()
                                .hover(move |s| s.opacity(0.8))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    dismiss_esc(this, TemplateGalleryAction::Dismiss, cx);
                                }))
                                .child(render_keycap("Esc", theme)),
                        ),
                )
                // Body: either Browse list or Save Current form
                .when(is_browse, |el| {
                    let custom_count = custom_templates.len();
                    el.child(
                        div()
                            .px_4()
                            .py(px(8.0))
                            .border_b_1()
                            .border_color(theme.border_subtle())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.accent)
                                            .child("›"),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .text_color(theme.text_primary)
                                            .child(search_input.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_faint())
                                    .child(format!(
                                        "{custom_count} custom · {} built-in",
                                        builtin_templates().len()
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("template-gallery-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p(px(6.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .when(entries.is_empty(), |list| {
                                list.child(
                                    div()
                                        .py_8()
                                        .flex()
                                        .justify_center()
                                        .text_xs()
                                        .text_color(theme.text_muted)
                                        .child("No templates match your filter."),
                                )
                            })
                            .children(entries.into_iter().enumerate().map(|(idx, entry)| {
                                let is_selected = idx == selected;
                                let is_custom = entry.is_custom();
                                let kind_label = entry.kind_label();
                                let name = entry.name().to_string();
                                let description = entry.description().to_string();
                                let row_id = match &entry {
                                    TemplateEntry::Builtin(spec) => {
                                        format!("tpl-row-builtin-{}", spec.id)
                                    }
                                    TemplateEntry::Custom { id, .. } => {
                                        format!("tpl-row-custom-{id}")
                                    }
                                };
                                let open_action = match &entry {
                                    TemplateEntry::Builtin(spec) => {
                                        TemplateGalleryAction::InstantiateBuiltin(spec.id.clone())
                                    }
                                    TemplateEntry::Custom { id, .. } => {
                                        TemplateGalleryAction::InstantiateCustom(*id)
                                    }
                                };
                                let delete_id = match &entry {
                                    TemplateEntry::Custom { id, .. } => Some(*id),
                                    TemplateEntry::Builtin(_) => None,
                                };
                                let on_open = on_action.clone();
                                let on_delete = on_action.clone();

                                div()
                                    .id(SharedString::from(row_id))
                                    .px_3()
                                    .py(px(8.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(if is_selected {
                                        theme.bg_hover
                                    } else {
                                        theme.bg_elevated
                                    })
                                    .hover(move |s| s.bg(theme.bg_hover))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        on_open(this, open_action.clone(), cx);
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
                                                            .text_xs()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.text_primary)
                                                            .child(name),
                                                    )
                                                    .child(
                                                        div()
                                                            .px(px(6.0))
                                                            .py(px(1.5))
                                                            .rounded_sm()
                                                            .bg(if is_custom {
                                                                theme.success_soft()
                                                            } else {
                                                                theme.accent_soft()
                                                            })
                                                            .text_size(px(10.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(if is_custom {
                                                                theme.success
                                                            } else {
                                                                theme.accent
                                                            })
                                                            .child(if is_custom {
                                                                "Custom"
                                                            } else {
                                                                kind_label
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.text_muted)
                                                    .child(if description.is_empty() {
                                                        kind_label.to_string()
                                                    } else {
                                                        description
                                                    }),
                                            ),
                                    )
                                    .when_some(delete_id, |row, id| {
                                        row.child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "tpl-delete-{id}"
                                                )))
                                                .px_2()
                                                .py(px(3.0))
                                                .rounded_sm()
                                                .text_xs()
                                                .text_color(theme.text_muted)
                                                .hover(move |s| {
                                                    s.bg(theme.error_soft()).text_color(theme.error)
                                                })
                                                .cursor_pointer()
                                                .child("Delete")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    on_delete(
                                                        this,
                                                        TemplateGalleryAction::DeleteCustom(id),
                                                        cx,
                                                    );
                                                })),
                                        )
                                    })
                            })),
                    )
                })
                .when(!is_browse, |el| {
                    let submit_cb = on_action.clone();
                    let submit_name = state.live_save_name.clone();
                    let submit_desc = state.live_save_desc.clone();

                    el.child(
                        div()
                            .id("template-gallery-save-body")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_4()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.text_muted)
                                            .child("TEMPLATE NAME"),
                                    )
                                    .child(
                                        div()
                                            .id("tpl-save-name-field")
                                            .px_3()
                                            .py(px(6.0))
                                            .rounded_md()
                                            .bg(theme.bg_input)
                                            .border_1()
                                            .border_color(theme.border)
                                            .text_xs()
                                            .text_color(theme.text_primary)
                                            .child(save_name_input.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.text_muted)
                                            .child("DESCRIPTION (OPTIONAL)"),
                                    )
                                    .child(
                                        div()
                                            .id("tpl-save-desc-field")
                                            .px_3()
                                            .py(px(6.0))
                                            .rounded_md()
                                            .bg(theme.bg_input)
                                            .border_1()
                                            .border_color(theme.border)
                                            .text_xs()
                                            .text_color(theme.text_primary)
                                            .child(save_desc_input.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .bg(theme.bg_panel)
                                    .border_1()
                                    .border_color(theme.border_subtle())
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(
                                        "Tip: Placeholders {{TODAY}}, {{AUTHOR_NAME}}, {{AUTHOR_ORG}}, {{AUTHOR_DSN}}, and {{AUTHOR_EMAIL}} expand automatically when creating a new document.",
                                    ),
                            )
                            .when_some(state.status_message.clone(), |box_el, msg| {
                                box_el.child(
                                    div().text_xs().text_color(theme.warning).child(msg),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("tpl-save-submit")
                                            .px_3()
                                            .py(px(6.0))
                                            .rounded_md()
                                            .bg(theme.accent)
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.on_accent)
                                            .hover(|s| s.opacity(0.9))
                                            .cursor_pointer()
                                            .child("Save Template")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let name = submit_name.borrow().clone();
                                                let description = submit_desc.borrow().clone();
                                                submit_cb(
                                                    this,
                                                    TemplateGalleryAction::SaveCurrent {
                                                        name,
                                                        description,
                                                    },
                                                    cx,
                                                );
                                            })),
                                    ),
                            ),
                    )
                })
                // Footer hints
                .child(
                    div()
                        .px_4()
                        .py(px(8.0))
                        .bg(theme.bg_panel)
                        .border_t_1()
                        .border_color(theme.border_subtle())
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(if is_browse {
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(render_footer_hint("↑↓", "Navigate", theme))
                                .child(render_footer_hint("↵", "Create", theme))
                                .child(render_footer_hint("Esc", "Close", theme))
                        } else {
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(render_footer_hint("Tab", "Switch Field", theme))
                                .child(render_footer_hint("↵", "Save", theme))
                                .child(render_footer_hint("Esc", "Close", theme))
                        })
                        .child(render_keycap(format_shortcut("Cmd/Ctrl+N"), theme)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::{Branch, Paragraph, Rank};
    use mfr_store::LocalStore;

    fn sample_author() -> PersonRecord {
        PersonRecord {
            id: Uuid::new_v4(),
            first_name: "Bestin".into(),
            middle_initial: Some("D".into()),
            last_name: "Blue".into(),
            suffix: None,
            rank: Rank::Capt,
            custom_rank: None,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Director of Operations".into(),
            org_symbol: "79 FS/DO".into(),
            org_name: Some("79th Fighter Squadron".into()),
            street_address: None,
            city_state_zip: None,
            dsn_phone: Some("493-5555".into()),
            comm_phone: None,
            email: Some("bestin.blue@us.af.mil".into()),
            is_default_author: true,
            use_count: 1,
            last_used_at: None,
        }
    }

    #[test]
    fn filters_builtin_and_custom_templates() {
        let store = LocalStore::open_in_memory().unwrap();
        let mut custom_doc = MfrDocument::new_mfr("Squadron Safety Briefing ({{TODAY}})");
        custom_doc.paragraphs = vec![Paragraph::new(
            0,
            "Prepared by {{AUTHOR_NAME}} ({{AUTHOR_ORG}}).",
        )];
        let saved = store
            .save_custom_template("Safety Brief MFR", "Monthly safety briefing record", &custom_doc)
            .unwrap();
        let custom_list = store.list_custom_templates().unwrap();

        // Empty query puts custom templates first, followed by all built-ins
        let all = filter_templates("", &custom_list);
        assert_eq!(all.len(), 1 + mfr_core::builtin_templates().len());
        assert!(all[0].is_custom());
        assert_eq!(all[0].name(), "Safety Brief MFR");

        // Query ranks custom template first
        let hits = filter_templates("safety", &custom_list);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].name(), saved.name);

        // Query matches built-in AAR template
        let aar_hits = filter_templates("after-action", &custom_list);
        assert!(!aar_hits.is_empty());
        assert!(aar_hits[0].name().contains("After-Action"));
    }

    #[test]
    fn custom_template_instantiation_expands_variables_and_deletes_cleanly() {
        let store = LocalStore::open_in_memory().unwrap();
        let author = sample_author();
        let mut tpl_doc = MfrDocument::new_mfr("Weekly Rollup - {{AUTHOR_ORG}}");
        tpl_doc.paragraphs = vec![Paragraph::new(
            0,
            "Contact {{AUTHOR_NAME}} at DSN {{AUTHOR_DSN}} or {{AUTHOR_EMAIL}}.",
        )];

        let saved = store
            .save_custom_template("Weekly Rollup", "Unit weekly summary", &tpl_doc)
            .unwrap();
        let doc = instantiate_custom_with_author(&saved, Some(&author));

        assert_ne!(doc.id, tpl_doc.id);
        assert_eq!(doc.subject, "Weekly Rollup - 79 FS/DO");
        assert_eq!(
            doc.paragraphs[0].text,
            "Contact Capt Bestin D. Blue at DSN 493-5555 or bestin.blue@us.af.mil."
        );
        assert!(doc.signature.is_some());

        assert!(store.delete_custom_template(saved.id).unwrap());
        assert!(store.list_custom_templates().unwrap().is_empty());
    }

    #[test]
    fn gallery_state_save_mode_edits_both_fields() {
        let mut state = TemplateGalleryState::default();
        state.open_save("My Briefing");
        assert_eq!(state.mode, TemplateGalleryMode::SaveCurrent);
        assert_eq!(state.save_name, "My Briefing");

        state.push_str(" v2");
        assert_eq!(state.save_name, "My Briefing v2");

        state.toggle_save_field();
        state.push_str("Standard wing template");
        assert_eq!(state.save_description, "Standard wing template");

        state.backspace();
        assert_eq!(state.save_description, "Standard wing templat");
    }
}
