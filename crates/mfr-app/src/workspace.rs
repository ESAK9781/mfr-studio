use std::time::Duration;

use chrono::Utc;
use gpui::{
    ClipboardItem, Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    MouseButton, SharedString, Subscription, Task, Window, actions, div, prelude::*, px, rgba,
};
use mfr_core::{
    Branch, DocumentKind, LetterheadMode, MfrDocument, PersonRecord, Rank, builtin_templates,
};
use mfr_layout::{LayoutMetrics, RenderedDocument, layout_document};
use mfr_lint::{
    Diagnostic, DiagnosticTarget, apply_all_safe_fixes, apply_fix, lint_document, lint_summary,
};
use mfr_store::{CustomTemplate, LocalStore};
use uuid::Uuid;

use crate::editor::EditorPane;
use crate::diagnostics::{
    DiagnosticsAction, DiagnosticsDrawerState, render_diagnostics_drawer,
};
use crate::modals::export_sign::{ExportModalEvent, ExportSignModal, OpenExport};
use crate::modals::palette::{
    PaletteAction, PaletteState, build_mcp_config_json, render_command_palette,
    resolve_mcp_binary_path,
};
use crate::modals::people::{
    InsertTarget, PeopleModal, PeopleModalEvent, apply_person_to_document,
    has_unsaved_signature_person, person_draft_from_signature, rank_and_filter_people,
};
use crate::modals::templates::{
    TemplateGalleryAction, TemplateGalleryMode, TemplateGalleryState,
    instantiate_builtin_with_author, instantiate_custom_with_author, render_template_gallery,
};
use crate::canvas::{Block, DocumentCanvas, next_letterhead_mode};
use crate::preview::{self, PreviewState, ToggleGuides, ZoomFit, ZoomIn, ZoomOut};
use crate::theme::Theme;

actions!(
    mfr_workspace,
    [
        OpenCommandPalette,
        OpenRecentLibrary,
        OpenTemplateGallery,
        OpenPeopleModal,
        ToggleDiagnosticsDrawer,
        ToggleSidebar,
        TogglePreview,
        DismissOverlay,
    ]
);

/// Debounce interval for background auto-save after local edits.
const AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// Polling interval for SQLite `PRAGMA data_version` live MCP sync.
const MCP_SYNC_POLL_INTERVAL: Duration = Duration::from_millis(1500);
/// Width of the on-demand library rail.
const SIDEBAR_W_PX: f32 = 232.0;
/// Width of the on-demand structured field panel.
const FIELD_PANEL_W_PX: f32 = 440.0;
/// Below this window width the toolbar switches to compact labels.
const COMPACT_TOOLBAR_PX: f32 = 1180.0;

/// Currently active modal overlay in the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveModal {
    CommandPalette,
    RecentLibrary,
    TemplateGallery,
}

/// Interactive state for the `Cmd/Ctrl+O` Recent MFRs instant search switcher.
#[derive(Debug, Default, Clone)]
pub struct LibraryModalState {
    pub query: String,
    pub selected_index: usize,
}

impl LibraryModalState {
    pub fn reset(&mut self) {
        self.query.clear();
        self.selected_index = 0;
    }

    pub fn push_str(&mut self, text: &str) {
        let filtered: String = text.chars().filter(|c| !c.is_control()).collect();
        if !filtered.is_empty() {
            self.query.push_str(&filtered);
            self.selected_index = 0;
        }
    }

    pub fn backspace(&mut self) {
        self.query.pop();
        self.selected_index = 0;
    }

    pub fn move_selection(&mut self, delta: isize, total: usize) {
        if total == 0 {
            self.selected_index = 0;
            return;
        }
        let current = self.selected_index.min(total - 1) as isize;
        let next = (current + delta).rem_euclid(total as isize) as usize;
        self.selected_index = next;
    }
}

/// Outcome of a `PRAGMA data_version` external sync poll against SQLite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalSyncOutcome {
    /// `PRAGMA data_version` has not changed since the last check.
    Unchanged,
    /// External writer updated the currently open document and it was reloaded live.
    UpdatedActiveDocument,
    /// External writer updated the currently open document, but local unsaved edits were preserved.
    PreservedLocalEdits,
    /// External writer changed other documents, personnel, or templates; sidebar/caches refreshed.
    RefreshedLibraryOnly,
}

/// Selects the initial document on startup:
/// 1. Crash-recovery autosave snapshot (if any),
/// 2. Most recently saved document in the library, or
/// 3. A fresh default-author-prefilled MFR (saved into the store if available).
pub fn startup_document(
    store: Option<&LocalStore>,
    default_author: Option<&PersonRecord>,
) -> MfrDocument {
    if let Some(s) = store {
        if let Ok(Some(autosaved)) = s.load_latest_autosave() {
            return autosaved;
        }
        if let Ok(docs) = s.list_documents()
            && let Some(latest) = docs.into_iter().next()
        {
            return latest;
        }
    }
    let doc = instantiate_builtin_with_author("mfr-meeting", default_author);
    if let Some(s) = store {
        let _ = s.save_document(&doc);
    }
    doc
}

/// Creates a new independent copy of `source` with a fresh UUID and `" (Copy)"` subject suffix.
pub fn duplicate_document(source: &MfrDocument) -> MfrDocument {
    let now = Utc::now();
    let mut copy = source.clone();
    copy.id = Uuid::new_v4();
    copy.created_at = now;
    copy.updated_at = now;
    let base = copy.subject.trim();
    copy.subject = if base.is_empty() {
        "Untitled MFR (Copy)".to_string()
    } else {
        format!("{base} (Copy)")
    };
    copy
}

/// Searches documents via SQLite FTS5 when a store is available, falling back to in-memory
/// case-insensitive substring matching.
pub fn search_library_documents(
    store: Option<&LocalStore>,
    cached: &[MfrDocument],
    query: &str,
) -> Vec<MfrDocument> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return cached.to_vec();
    }
    if let Some(s) = store
        && let Ok(found) = s.search_documents(trimmed)
    {
        return found;
    }
    let q = trimmed.to_lowercase();
    cached
        .iter()
        .filter(|doc| {
            doc.subject.to_lowercase().contains(&q)
                || doc
                    .memorandum_for
                    .iter()
                    .any(|m| m.to_lowercase().contains(&q))
                || doc
                    .paragraphs
                    .iter()
                    .any(|p| p.text.to_lowercase().contains(&q))
                || doc.tags.iter().any(|t| t.to_lowercase().contains(&q))
        })
        .cloned()
        .collect()
}

/// Polls SQLite `PRAGMA data_version` and synchronizes external changes (e.g. from `mfr-mcp`)
/// into the workspace without clobbering active unsaved edits.
pub fn sync_from_store(
    store: &LocalStore,
    last_data_version: &mut i64,
    active_doc: &mut MfrDocument,
    doc_dirty: bool,
    recent_documents: &mut Vec<MfrDocument>,
    cached_people: &mut Vec<PersonRecord>,
    custom_templates: &mut Vec<CustomTemplate>,
) -> ExternalSyncOutcome {
    let Ok(version) = store.data_version() else {
        return ExternalSyncOutcome::Unchanged;
    };
    if version == *last_data_version {
        return ExternalSyncOutcome::Unchanged;
    }
    *last_data_version = version;

    if let Ok(docs) = store.list_documents() {
        *recent_documents = docs;
    }
    if let Ok(people) = store.list_personnel() {
        *cached_people = people;
    }
    if let Ok(templates) = store.list_custom_templates() {
        *custom_templates = templates;
    }

    if let Ok(Some(external_doc)) = store.get_document(active_doc.id)
        && external_doc != *active_doc
    {
        if doc_dirty {
            return ExternalSyncOutcome::PreservedLocalEdits;
        }
        *active_doc = external_doc;
        return ExternalSyncOutcome::UpdatedActiveDocument;
    }

    ExternalSyncOutcome::RefreshedLibraryOnly
}

/// Root minimalist GPUI workspace view.
pub struct WorkspaceView {
    pub theme: Theme,
    /// Library rail (recent documents, templates, people). Hidden by default: the document
    /// view is paper-first (SPEC §6); `Cmd/Ctrl+B` opens it on demand.
    pub show_sidebar: bool,
    /// Last laid-out window width (drives the compact toolbar on narrow windows).
    window_w: f32,
    /// Width available to the paper canvas (window minus any on-demand side panels).
    canvas_w: f32,
    /// Structured field panel (`Cmd/Ctrl+\`). Hidden by default; the paper is the editor.
    pub show_fields: bool,
    /// DocumentKind selector popover in the toolbar.
    pub kind_menu_open: bool,
    pub show_diagnostics: bool,
    pub document: MfrDocument,
    pub recent_documents: Vec<MfrDocument>,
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
    pub library_state: LibraryModalState,
    pub template_gallery_state: TemplateGalleryState,
    pub preview: PreviewState,
    /// Block the optional field panel should focus (click-to-focus requests).
    pub focused_field: Option<Block>,
    pub focus_handle: FocusHandle,
    pub export_modal: Option<Entity<ExportSignModal>>,
    export_subscription: Option<Subscription>,
    people_modal: Option<Entity<PeopleModal>>,
    _people_modal_sub: Option<Subscription>,
    people_status: Option<String>,
    /// Persistence / auto-save / live MCP sync state.
    doc_dirty: bool,
    local_edit_seq: u64,
    scheduled_edit_seq: u64,
    autosave_task: Option<Task<()>>,
    _sync_poll_task: Option<Task<()>>,
    _window_activation_sub: Option<Subscription>,
    last_data_version: i64,
    save_status: Option<String>,
    /// Optional structured field panel (Tasker 11), shown on demand beside the canvas.
    pub editor: Entity<EditorPane>,
    /// Paper-first WYSIWYG document canvas (Tasker 21).
    pub canvas: Entity<DocumentCanvas>,
}

impl WorkspaceView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Visual-verification runs must never touch the user's real library.
        let store = if cfg!(feature = "screenshot") {
            LocalStore::open_in_memory()
        } else {
            LocalStore::open_default().or_else(|_| LocalStore::open_in_memory())
        }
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
        let document = startup_document(store.as_ref(), default_author);
        let recent_documents = store
            .as_ref()
            .and_then(|s| s.list_documents().ok())
            .unwrap_or_else(|| vec![document.clone()]);
        let last_data_version = store
            .as_ref()
            .and_then(|s| s.data_version().ok())
            .unwrap_or(0);
        let rendered = layout_document(&document);
        let layout = rendered.metrics.clone();
        let diagnostics = lint_document(&document, &layout);
        let workspace = cx.weak_entity();
        let editor = cx.new(|cx| EditorPane::new(workspace.clone(), window, cx));
        let canvas = cx.new(|cx| DocumentCanvas::new(workspace, window, cx));

        // Live MCP sync: poll SQLite `PRAGMA data_version` every 1.5s in the background
        // and immediately on window activation/focus.
        let sync_poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(MCP_SYNC_POLL_INTERVAL).await;
                let keep_running = this
                    .update(cx, |ws, cx| {
                        ws.poll_external_sync(cx);
                    })
                    .is_ok();
                if !keep_running {
                    break;
                }
            }
        }));
        let window_activation_sub = Some(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.poll_external_sync(cx);
            }
        }));

        Self {
            theme: Theme::dark(),
            show_sidebar: false,
            window_w: f32::from(window.viewport_size().width),
            canvas_w: f32::from(window.viewport_size().width),
            show_fields: false,
            kind_menu_open: false,
            show_diagnostics: false,
            document,
            recent_documents,
            cached_people,
            custom_templates,
            store,
            layout,
            rendered,
            diagnostics,
            editor,
            canvas,
            diagnostics_state: DiagnosticsDrawerState::default(),
            highlighted_target: None,
            active_modal: None,
            palette_state: PaletteState::default(),
            library_state: LibraryModalState::default(),
            template_gallery_state: TemplateGalleryState::default(),
            preview: PreviewState::default(),
            focused_field: None,
            focus_handle: cx.focus_handle(),
            export_modal: None,
            export_subscription: None,
            people_modal: None,
            _people_modal_sub: None,
            people_status: None,
            doc_dirty: false,
            local_edit_seq: 0,
            scheduled_edit_seq: 0,
            autosave_task: None,
            _sync_poll_task: sync_poll_task,
            _window_activation_sub: window_activation_sub,
            last_data_version,
            save_status: Some("Saved".into()),
        }
    }

    pub fn toggle_sidebar(&mut self) {
        self.show_sidebar = !self.show_sidebar;
    }

    /// Width (px) available to the paper canvas; drives "Fit" zoom.
    pub fn canvas_width(&self) -> f32 {
        self.canvas_w
    }

    fn compute_canvas_width(&self, window_w: f32) -> f32 {
        let mut w = window_w;
        if self.show_sidebar {
            w -= SIDEBAR_W_PX;
        }
        if self.show_fields {
            w -= FIELD_PANEL_W_PX;
        }
        w.max(320.0)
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
        self.recompute_clean();
        self.doc_dirty = true;
        self.local_edit_seq = self.local_edit_seq.wrapping_add(1);
        self.save_status = Some("Saving...".into());
    }

    /// Recomputes layout & lint without marking the active document dirty (used after
    /// loading from disk or applying an external MCP sync update).
    fn recompute_clean(&mut self) {
        self.rendered = layout_document(&self.document);
        self.layout = self.rendered.metrics.clone();
        self.diagnostics = lint_document(&self.document, &self.layout);
    }

    /// Schedules a debounced 500ms auto-save using GPUI's native background timer.
    /// Calling this again within 500ms cancels the previous pending timer.
    fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        // Persist a lightweight crash-recovery snapshot immediately? No — keep keystrokes
        // <8ms by deferring SQLite writes to the 500ms debounce timer.
        let generation = self.local_edit_seq;
        self.autosave_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTOSAVE_DEBOUNCE).await;
            let _ = this.update(cx, |ws, cx| {
                if ws.local_edit_seq == generation {
                    ws.flush_save_now();
                    cx.notify();
                }
            });
        }));
    }

    /// Immediately persists the active document to `LocalStore` and refreshes the library list.
    pub fn flush_save_now(&mut self) {
        self.autosave_task = None;
        if let Some(store) = &self.store {
            if store.save_document(&self.document).is_ok() {
                let _ = store.clear_autosave(self.document.id);
                self.doc_dirty = false;
                self.save_status = Some("Saved".into());
                if let Ok(docs) = store.list_documents() {
                    self.recent_documents = docs;
                }
            }
        } else {
            self.doc_dirty = false;
            self.save_status = Some("Saved (memory)".into());
        }
    }

    /// Refreshes cached library documents from `LocalStore`.
    pub fn refresh_recent_documents(&mut self) {
        if let Some(store) = &self.store
            && let Ok(docs) = store.list_documents()
        {
            self.recent_documents = docs;
        }
    }

    /// Polls SQLite `PRAGMA data_version` and merges external MCP changes live without
    /// clobbering active unsaved keystrokes.
    pub fn poll_external_sync(&mut self, cx: &mut Context<Self>) {
        let Some(store) = &self.store else {
            return;
        };
        let outcome = sync_from_store(
            store,
            &mut self.last_data_version,
            &mut self.document,
            self.doc_dirty,
            &mut self.recent_documents,
            &mut self.cached_people,
            &mut self.custom_templates,
        );
        match outcome {
            ExternalSyncOutcome::Unchanged => {}
            ExternalSyncOutcome::UpdatedActiveDocument => {
                self.recompute_clean();
                self.save_status = Some("Synced from MCP".into());
                self.sync_people_modal(cx);
                cx.notify();
            }
            ExternalSyncOutcome::PreservedLocalEdits => {
                self.save_status = Some("MCP update deferred (unsaved local edits)".into());
                self.sync_people_modal(cx);
                cx.notify();
            }
            ExternalSyncOutcome::RefreshedLibraryOnly => {
                self.save_status = Some("Library synced from MCP".into());
                self.sync_people_modal(cx);
                cx.notify();
            }
        }
    }

    /// Opens an existing document from the library, flushing any unsaved edits first.
    pub fn open_recent_document(&mut self, id: Uuid) {
        if self.document.id == id {
            self.active_modal = None;
            return;
        }
        if self.doc_dirty {
            self.flush_save_now();
        }
        let loaded = self
            .store
            .as_ref()
            .and_then(|s| s.get_document(id).ok().flatten())
            .or_else(|| self.recent_documents.iter().find(|d| d.id == id).cloned());
        if let Some(doc) = loaded {
            self.document = doc;
            self.highlighted_target = None;
            self.doc_dirty = false;
            self.autosave_task = None;
            self.scheduled_edit_seq = self.local_edit_seq;
            self.save_status = Some("Saved".into());
            self.recompute_clean();
        }
        self.active_modal = None;
    }

    /// Creates a duplicate of the specified document (or active doc), saves it, and opens it.
    pub fn duplicate_recent_document(&mut self, id: Uuid) {
        if self.doc_dirty {
            self.flush_save_now();
        }
        let source = if self.document.id == id {
            Some(self.document.clone())
        } else {
            self.store
                .as_ref()
                .and_then(|s| s.get_document(id).ok().flatten())
                .or_else(|| self.recent_documents.iter().find(|d| d.id == id).cloned())
        };
        let Some(src) = source else {
            return;
        };
        let copy = duplicate_document(&src);
        if let Some(store) = &self.store {
            let _ = store.save_document(&copy);
        }
        self.document = copy;
        self.highlighted_target = None;
        self.doc_dirty = false;
        self.autosave_task = None;
        self.scheduled_edit_seq = self.local_edit_seq;
        self.save_status = Some("Duplicated & saved".into());
        self.recompute_clean();
        self.refresh_recent_documents();
    }

    /// Deletes a document from the library. If it was the active document, switches to the
    /// next most recent document or creates a fresh default-author MFR.
    pub fn delete_recent_document(&mut self, id: Uuid) {
        if let Some(store) = &self.store {
            let _ = store.delete_document(id);
        }
        self.recent_documents.retain(|d| d.id != id);
        if self.document.id == id {
            self.doc_dirty = false;
            self.autosave_task = None;
            if let Some(next) = self.recent_documents.first().cloned() {
                self.document = next;
            } else {
                let author = self.default_author().cloned();
                let fresh = instantiate_builtin_with_author("mfr-blank", author.as_ref());
                if let Some(store) = &self.store {
                    let _ = store.save_document(&fresh);
                }
                self.document = fresh;
                self.refresh_recent_documents();
            }
            self.highlighted_target = None;
            self.scheduled_edit_seq = self.local_edit_seq;
            self.save_status = Some("Deleted".into());
            self.recompute_clean();
        }
    }

    /// Creates a new blank MFR pre-filled with the default author and persists it immediately.
    pub fn create_new_document(&mut self) {
        if self.doc_dirty {
            self.flush_save_now();
        }
        let author = self.default_author().cloned();
        let fresh = instantiate_builtin_with_author("mfr-blank", author.as_ref());
        if let Some(store) = &self.store {
            let _ = store.save_document(&fresh);
        }
        self.document = fresh;
        self.highlighted_target = None;
        self.doc_dirty = false;
        self.autosave_task = None;
        self.scheduled_edit_seq = self.local_edit_seq;
        self.save_status = Some("Saved".into());
        self.recompute_clean();
        self.refresh_recent_documents();
    }

    pub fn open_recent_library(&mut self) {
        if self.doc_dirty {
            self.flush_save_now();
        }
        self.refresh_recent_documents();
        self.library_state.reset();
        self.active_modal = Some(ActiveModal::RecentLibrary);
    }

    fn copy_mcp_config(&mut self, cx: &mut Context<Self>) {
        let binary_path = resolve_mcp_binary_path();
        let json = build_mcp_config_json(&binary_path);
        cx.write_to_clipboard(ClipboardItem::new_string(json));
        self.save_status = Some("Copied MCP config JSON to clipboard".into());
    }

    fn filtered_library_documents(&self) -> Vec<MfrDocument> {
        search_library_documents(
            self.store.as_ref(),
            &self.recent_documents,
            &self.library_state.query,
        )
    }

    /// Click-to-focus hook (palette, diagnostics, screenshots): edits `block` inline on the
    /// paper, or in the field panel when that panel is open.
    pub fn focus_editor_field(&mut self, block: Block, cx: &mut Context<Self>) {
        if self.show_fields {
            self.focused_field = Some(block);
        } else {
            self.canvas.update(cx, |c, cx| c.request_focus(block, cx));
        }
        cx.notify();
    }

    /// `← Home`: leaves the document for the library. Until the landing page lands
    /// (Tasker 20) this opens the instant-search Recent MFRs switcher.
    pub fn go_home(&mut self, cx: &mut Context<Self>) {
        self.flush_save_now();
        self.canvas.update(cx, |c, cx| c.deactivate(cx));
        self.open_recent_library();
    }

    /// Toolbar `Save`: writes the document to the local library immediately.
    pub fn save_now(&mut self) {
        self.flush_save_now();
        self.save_status = Some("Saved".into());
    }

    pub fn toggle_theme(&mut self) {
        self.theme = if self.theme.is_dark {
            Theme::light()
        } else {
            Theme::dark()
        };
    }

    pub fn load_template(&mut self, template_id: &str) {
        if self.doc_dirty {
            self.flush_save_now();
        }
        let author = self.default_author().cloned();
        self.document = instantiate_builtin_with_author(template_id, author.as_ref());
        self.highlighted_target = None;
        self.recompute();
        self.flush_save_now();
    }

    pub fn load_custom_template(&mut self, id: Uuid) {
        let Some(tpl) = self.custom_templates.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if self.doc_dirty {
            self.flush_save_now();
        }
        let author = self.default_author().cloned();
        self.document = instantiate_custom_with_author(&tpl, author.as_ref());
        self.highlighted_target = None;
        self.recompute();
        self.flush_save_now();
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
        if self.kind_menu_open {
            self.kind_menu_open = false;
        } else if self.active_modal.is_some() {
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

    fn execute_palette_action(&mut self, action: PaletteAction, cx: &mut Context<Self>) {
        self.active_modal = None;
        match action {
            PaletteAction::OpenRecentLibrary => {
                self.open_recent_library();
                return;
            }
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
            PaletteAction::CopyMcpConfig => {
                self.copy_mcp_config(cx);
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
                self.toggle_sidebar();
                return;
            }
            PaletteAction::TogglePreview => {
                self.show_fields = !self.show_fields;
                return;
            }
            PaletteAction::ToggleFocusMode => {
                // The paper canvas is always on screen; focus mode just clears side panels.
                if self.show_sidebar || self.show_fields || self.show_diagnostics {
                    self.show_sidebar = false;
                    self.show_fields = false;
                    self.show_diagnostics = false;
                } else {
                    self.show_fields = true;
                }
                return;
            }
            PaletteAction::ToggleTheme => {
                self.toggle_theme();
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

    fn handle_diagnostics_action(&mut self, action: DiagnosticsAction, cx: &mut Context<Self>) {
        match action {
            DiagnosticsAction::JumpToTarget(target) => {
                if let Some(block) = Block::for_target(&target, &self.document) {
                    self.focus_editor_field(block, cx);
                }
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
                    ActiveModal::RecentLibrary => {
                        let total = self.filtered_library_documents().len();
                        self.library_state.move_selection(-1, total);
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
                    ActiveModal::RecentLibrary => {
                        let total = self.filtered_library_documents().len();
                        self.library_state.move_selection(1, total);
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
                            self.execute_palette_action(action, cx);
                        }
                    }
                    ActiveModal::RecentLibrary => {
                        let docs = self.filtered_library_documents();
                        if let Some(doc) = docs.get(
                            self.library_state
                                .selected_index
                                .min(docs.len().saturating_sub(1)),
                        ) {
                            let id = doc.id;
                            self.open_recent_document(id);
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
                    ActiveModal::RecentLibrary => self.library_state.backspace(),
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
                        ActiveModal::RecentLibrary => self.library_state.push_str(text),
                        ActiveModal::TemplateGallery => self.template_gallery_state.push_str(text),
                    }
                    cx.notify();
                }
            }
        }
    }

    /// Ultra-thin (36px) document toolbar: navigation + kind, structure inserts, view toggles,
    /// save, zoom, the AFH 33-337 compliance pill, export/sign, settings, and theme.
    fn render_topbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let compact = self.window_w < COMPACT_TOOLBAR_PX;
        let summary = lint_summary(&self.diagnostics);
        let lint_color = if summary.errors > 0 {
            t.error
        } else if summary.warnings > 0 {
            t.warning
        } else {
            t.success
        };
        let pill_text = match (summary.is_clean(), compact) {
            (true, false) => "AFH 33-337 \u{2713}".to_string(),
            (true, true) => "\u{2713}".to_string(),
            (false, false) => format!("AFH 33-337 \u{00b7} {}", summary.errors + summary.warnings + summary.infos),
            (false, true) => format!("{}", summary.errors + summary.warnings + summary.infos),
        };
        let pct = self.preview.effective_percent(self.canvas_w);
        let fit = self.preview.zoom == preview::Zoom::Fit;
        let label = |full: &'static str, short: &'static str| if compact { short } else { full };

        div()
            .flex_none()
            .h(px(36.0))
            .w_full()
            .px(px(6.0))
            .bg(t.bg_panel)
            .border_b_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(
                ghost_button("go-home", label("\u{2190} Home", "\u{2190}"), false, t)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.go_home(cx);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("kind-pill")
                    .flex_none()
                    .h(px(24.0))
                    .px(px(9.0))
                    .ml(px(2.0))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .rounded_full()
                    .border_1()
                    .border_color(t.accent.opacity(if self.kind_menu_open { 0.7 } else { 0.35 }))
                    .bg(t.accent.opacity(0.10))
                    .text_xs()
                    .whitespace_nowrap()
                    .text_color(t.accent)
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.accent.opacity(0.18)))
                    .child(kind_short_label(self.document.kind, compact))
                    .child(div().text_color(t.accent.opacity(0.7)).child("\u{25be}"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.kind_menu_open = !this.kind_menu_open;
                        cx.notify();
                    })),
            )
            .child(div().mx(px(4.0)).child(divider(t)))
            .child(
                ghost_button("add-paragraph", label("+ Paragraph", "+ Para"), false, t).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.canvas.update(cx, |c, cx| c.add_paragraph(false, window, cx));
                    }),
                ),
            )
            .child(
                ghost_button("add-subparagraph", label("+ Subparagraph", "+ Sub"), false, t).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.canvas.update(cx, |c, cx| c.add_paragraph(true, window, cx));
                    }),
                ),
            )
            .child(
                ghost_button("signature", label("Signature", "Sig"), false, t).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.canvas.update(cx, |c, cx| c.signature_action(window, cx));
                    },
                )),
            )
            .child(
                ghost_button(
                    "letterhead",
                    label("Letterhead", "Head"),
                    self.document.letterhead.mode == LetterheadMode::ComputerGenerated,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.document.letterhead.mode = next_letterhead_mode(&this.document.letterhead.mode);
                    this.document.updated_at = Utc::now();
                    this.recompute();
                    cx.notify();
                })),
            )
            .child(
                ghost_button("toggle-guides", "Guides", self.preview.show_guides, t).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.preview.show_guides = !this.preview.show_guides;
                        cx.notify();
                    }),
                ),
            )
            .child(div().flex_1().min_w(px(4.0)))
            .child(
                ghost_button("save", "Save", false, t).on_click(cx.listener(|this, _, _, cx| {
                    this.save_now();
                    cx.notify();
                })),
            )
            .child(div().mx(px(2.0)).child(divider(t)))
            .child(
                ghost_button("zoom-out", "\u{2212}", false, t).on_click(cx.listener(|this, _, _, cx| {
                    this.preview.zoom_out(this.canvas_w);
                    cx.notify();
                })),
            )
            .child(
                div()
                    .id("zoom-fit")
                    .flex_none()
                    .h(px(24.0))
                    .w(px(46.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .text_xs()
                    .text_color(if fit { t.text_primary } else { t.text_muted })
                    .when(fit, |el| el.bg(t.bg_hover))
                    .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                    .cursor_pointer()
                    .child(if fit { "Fit".to_string() } else { format!("{pct}%") })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.preview.zoom = preview::Zoom::Fit;
                        cx.notify();
                    })),
            )
            .child(
                ghost_button("zoom-in", "+", false, t).on_click(cx.listener(|this, _, _, cx| {
                    this.preview.zoom_in(this.canvas_w);
                    cx.notify();
                })),
            )
            .child(div().mx(px(2.0)).child(divider(t)))
            .child(
                div()
                    .id("compliance-pill")
                    .flex_none()
                    .h(px(24.0))
                    .px(px(9.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .rounded_full()
                    .border_1()
                    .border_color(lint_color.opacity(0.45))
                    .bg(lint_color.opacity(if self.show_diagnostics { 0.2 } else { 0.08 }))
                    .text_xs()
                    .whitespace_nowrap()
                    .text_color(lint_color)
                    .cursor_pointer()
                    .hover(move |s| s.bg(lint_color.opacity(0.2)))
                    .child(div().flex_none().size(px(6.0)).rounded_full().bg(lint_color))
                    .child(pill_text)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_diagnostics = !this.show_diagnostics;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("open-export")
                    .flex_none()
                    .h(px(24.0))
                    .ml(px(4.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .rounded(px(6.0))
                    .text_xs()
                    .whitespace_nowrap()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(t.accent)
                    .text_color(t.on_accent)
                    .hover(|s| s.opacity(0.88))
                    .cursor_pointer()
                    .child(label("Export / Sign", "Export"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_export(window, cx))),
            )
            .child(
                // Settings: the command palette hosts document & app preferences until the
                // persistent Settings modal (Tasker 25) is wired here.
                ghost_button("open-settings", "\u{2699}", false, t).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.open_command_palette();
                        cx.notify();
                    },
                )),
            )
            .child(
                ghost_button("toggle-theme", if t.is_dark { "\u{2600}" } else { "\u{263e}" }, false, t)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_theme();
                        cx.notify();
                    })),
            )
    }

    /// DocumentKind selector popover under the toolbar pill.
    fn render_kind_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let current = self.document.kind;
        div()
            .id("kind-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.kind_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("kind-menu")
                    .absolute()
                    .top(px(38.0))
                    .left(px(self.kind_menu_left()))
                    .w(px(250.0))
                    .p(px(4.0))
                    .rounded(px(8.0))
                    .bg(t.bg_elevated)
                    .border_1()
                    .border_color(t.border)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(DOCUMENT_KINDS.iter().enumerate().map(|(i, &kind)| {
                        let active = kind == current;
                        div()
                            .id(("kind-option", i))
                            .h(px(28.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .rounded(px(5.0))
                            .text_xs()
                            .text_color(if active { t.accent } else { t.text_primary })
                            .when(active, |el| el.bg(t.accent.opacity(0.1)))
                            .hover(move |s| s.bg(t.bg_hover))
                            .cursor_pointer()
                            .child(kind.display_name())
                            .when(active, |el| el.child("\u{2713}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let author = this.default_author().cloned();
                                this.document.set_document_kind(kind, author.as_ref());
                                this.document.updated_at = Utc::now();
                                this.kind_menu_open = false;
                                this.recompute();
                                cx.notify();
                            }))
                    })),
            )
    }

    fn kind_menu_left(&self) -> f32 {
        if self.window_w < COMPACT_TOOLBAR_PX { 34.0 } else { 74.0 }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let templates = builtin_templates();
        let active_id = self.document.id;

        div()
            .id("workspace-sidebar")
            .flex_none()
            .w(px(SIDEBAR_W_PX))
            .h_full()
            .min_h_0()
            .bg(t.bg_panel)
            .border_r_1()
            .border_color(t.border)
            .px_2()
            .py_3()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_5()
            // Recent MFRs Library section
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
                            .px_2()
                            .pb_1()
                            .child(rail_heading("Recent", t))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        rail_link("sidebar-new-mfr", "+ New", t)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.create_new_document();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        rail_link("sidebar-search-library", "Search", t)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.open_recent_library();
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .when(self.recent_documents.is_empty(), |el| {
                        el.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(t.text_muted)
                                .child("No saved MFRs yet."),
                        )
                    })
                    .children(self.recent_documents.iter().take(8).map(|doc| {
                        let id = doc.id;
                        let is_active = id == active_id;
                        let title = if doc.subject.trim().is_empty() {
                            "Untitled MFR".to_string()
                        } else {
                            doc.subject.clone()
                        };
                        let subtitle = format!(
                            "{} · {}",
                            doc.formatted_date(),
                            doc.kind.display_name()
                        );
                        let group = SharedString::from(format!("recent-row-{id}"));
                        div()
                            .id(SharedString::from(format!("recent-doc-{id}")))
                            .group(group.clone())
                            .w_full()
                            .min_w_0()
                            .px_2()
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .when(is_active, |el| el.bg(t.bg_hover))
                            .hover(move |s| s.bg(t.bg_hover))
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_recent_document(id);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .font_weight(if is_active {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(t.text_primary)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap(px(2.0))
                                            .invisible()
                                            .group_hover(group.clone(), |s| s.visible())
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!("dup-doc-{id}")))
                                                    .px(px(4.0))
                                                    .rounded_sm()
                                                    .text_xs()
                                                    .text_color(t.text_muted)
                                                    .hover(move |s| {
                                                        s.bg(t.bg_elevated).text_color(t.accent)
                                                    })
                                                    .child("Dup")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.duplicate_recent_document(id);
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!("del-doc-{id}")))
                                                    .px(px(4.0))
                                                    .rounded_sm()
                                                    .text_xs()
                                                    .text_color(t.text_muted)
                                                    .hover(move |s| {
                                                        s.bg(t.bg_elevated).text_color(t.error)
                                                    })
                                                    .child("×")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.delete_recent_document(id);
                                                        cx.notify();
                                                    })),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(t.text_muted)
                                    .child(subtitle),
                            )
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
                            .px_2()
                            .pb_1()
                            .child(rail_heading("Templates", t))
                            .child(
                                rail_link("sidebar-template-gallery", "Gallery", t)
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
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .px_2()
                            .py(px(5.0))
                            .rounded(px(6.0))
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
                            .px_2()
                            .pb_1()
                            .child(rail_heading("People", t))
                            .child(
                                rail_link("open-people-modal-btn", "Manage", t)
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
                                    .w_full()
                                    .min_w_0()
                                    .truncate()
                                    .px_2()
                                    .py(px(5.0))
                                    .rounded(px(6.0))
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

    fn render_recent_library_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let docs = self.filtered_library_documents();
        let selected = self
            .library_state
            .selected_index
            .min(docs.len().saturating_sub(1));
        let active_id = self.document.id;
        let query_is_empty = self.library_state.query.is_empty();
        let query_display = if query_is_empty {
            "Search MFRs by subject, body, recipient, or tag...".to_string()
        } else {
            self.library_state.query.clone()
        };

        div()
            .id("library-backdrop")
            .absolute()
            .inset_0()
            .bg(rgba(0x00000088))
            .occlude()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.0))
            .on_click(cx.listener(|this, _, _, cx| {
                this.active_modal = None;
                cx.notify();
            }))
            .child(
                div()
                    .id("library-dialog")
                    .w(px(620.0))
                    .max_h(px(480.0))
                    .bg(t.bg_elevated)
                    .border_1()
                    .border_color(t.border)
                    .rounded_md()
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_click(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(t.accent)
                                            .child("LIBRARY"),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(if query_is_empty {
                                                t.text_muted
                                            } else {
                                                t.text_primary
                                            })
                                            .child(query_display),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded_sm()
                                    .bg(t.bg_panel)
                                    .border_1()
                                    .border_color(t.border)
                                    .text_xs()
                                    .text_color(t.text_muted)
                                    .child("ESC"),
                            ),
                    )
                    .child(
                        div()
                            .id("library-list")
                            .flex_1()
                            .max_h(px(350.0))
                            .overflow_y_scroll()
                            .p_2()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .when(docs.is_empty(), |el| {
                                el.child(
                                    div()
                                        .py_6()
                                        .flex()
                                        .justify_center()
                                        .text_xs()
                                        .text_color(t.text_muted)
                                        .child("No matching MFRs."),
                                )
                            })
                            .children(docs.into_iter().enumerate().map(|(idx, doc)| {
                                let id = doc.id;
                                let is_selected = idx == selected;
                                let is_active = id == active_id;
                                let title = if doc.subject.trim().is_empty() {
                                    "Untitled MFR".to_string()
                                } else {
                                    doc.subject.clone()
                                };
                                let meta = format!(
                                    "{} · {} · {} words",
                                    doc.kind.display_name(),
                                    doc.formatted_date(),
                                    doc.word_count()
                                );
                                div()
                                    .id(SharedString::from(format!("library-item-{id}")))
                                    .px_3()
                                    .py_2()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .bg(if is_selected {
                                        t.bg_hover
                                    } else {
                                        t.bg_elevated
                                    })
                                    .hover(move |s| s.bg(t.bg_hover))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_recent_document(id);
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_weight(if is_selected {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            })
                                                            .text_color(t.text_primary)
                                                            .child(title),
                                                    )
                                                    .when(is_active, |el| {
                                                        el.child(
                                                            div()
                                                                .px(px(4.0))
                                                                .rounded_sm()
                                                                .bg(t.bg_panel)
                                                                .border_1()
                                                                .border_color(t.accent)
                                                                .text_xs()
                                                                .text_color(t.accent)
                                                                .child("Open"),
                                                        )
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(t.text_muted)
                                                    .child(meta),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "library-dup-{id}"
                                                    )))
                                                    .px_2()
                                                    .py(px(2.0))
                                                    .rounded_sm()
                                                    .bg(t.bg_panel)
                                                    .border_1()
                                                    .border_color(t.border)
                                                    .text_xs()
                                                    .text_color(t.text_muted)
                                                    .hover(move |s| s.text_color(t.accent))
                                                    .child("Duplicate")
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.duplicate_recent_document(id);
                                                            this.active_modal = None;
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "library-del-{id}"
                                                    )))
                                                    .px_2()
                                                    .py(px(2.0))
                                                    .rounded_sm()
                                                    .bg(t.bg_panel)
                                                    .border_1()
                                                    .border_color(t.border)
                                                    .text_xs()
                                                    .text_color(t.text_muted)
                                                    .hover(move |s| s.text_color(t.error))
                                                    .child("Delete")
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.delete_recent_document(id);
                                                            cx.notify();
                                                        },
                                                    )),
                                            ),
                                    )
                            })),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_2()
                            .bg(t.bg_panel)
                            .border_t_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(t.text_muted)
                            .child("Up/Down Navigate  ·  Enter Open  ·  Esc Close")
                            .child("Cmd/Ctrl+O"),
                    ),
            )
    }

    /// Minimal 24px status strip: document facts on the left, save/autosave state on the right.
    fn render_statusbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let pages = self.layout.page_count;
        let sep = move || div().flex_none().text_color(t.text_muted.opacity(0.5)).child("\u{00b7}");
        let editing = self.canvas.read(cx).active_block().map(|b| b.label());
        let m = self.layout.margins;
        div()
            .flex_none()
            .h(px(24.0))
            .w_full()
            .px_3()
            .bg(t.bg_panel)
            .border_t_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .text_size(px(11.0))
            .text_color(t.text_muted)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(format!("{} words", self.document.word_count()))
                    .child(sep())
                    .child(format!("{pages} {}", if pages == 1 { "page" } else { "pages" }))
                    .child(sep())
                    .child(format!("Times New Roman {}pt", self.layout.font_size_pt as u32))
                    .child(sep())
                    .child(format!("{:.2}\" margins", m.left_pt / 72.0))
                    .when_some(editing, |el, label| {
                        el.child(sep()).child(div().text_color(t.accent).child(format!("Editing {label}")))
                    })
                    .when_some(self.people_status.as_ref(), |el, msg| {
                        el.child(sep()).child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(t.accent)
                                .child(msg.clone()),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .whitespace_nowrap()
                    .when_some(self.save_status.as_ref(), |el, msg| {
                        el.child(
                            div()
                                .text_color(if self.doc_dirty { t.warning } else { t.text_muted })
                                .child(msg.clone()),
                        )
                    })
                    .child(sep())
                    .child("Local library \u{00b7} autosave on"),
            )
    }
}

/// Document kinds offered by the toolbar selector.
const DOCUMENT_KINDS: [DocumentKind; 6] = [
    DocumentKind::MfrSeparatePage,
    DocumentKind::MfrExplanatoryNote,
    DocumentKind::MfrCompactNote,
    DocumentKind::OfficialMemo,
    DocumentKind::InTurnMemo,
    DocumentKind::IndorsementMemo,
];

fn kind_short_label(kind: DocumentKind, compact: bool) -> &'static str {
    match (kind, compact) {
        (DocumentKind::MfrSeparatePage, _) => "MFR",
        (DocumentKind::MfrExplanatoryNote, false) => "MFR Note",
        (DocumentKind::MfrExplanatoryNote, true) => "Note",
        (DocumentKind::MfrCompactNote, _) => "MR:",
        (DocumentKind::OfficialMemo, false) => "Official Memo",
        (DocumentKind::OfficialMemo, true) => "Memo",
        (DocumentKind::InTurnMemo, _) => "IN TURN",
        (DocumentKind::IndorsementMemo, false) => "Indorsement",
        (DocumentKind::IndorsementMemo, true) => "Ind",
    }
}

/// Small top-bar text button; `active` renders it as a pressed toggle.
fn ghost_button(
    id: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(24.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .text_xs()
        .whitespace_nowrap()
        .text_color(if active { t.text_primary } else { t.text_muted })
        .when(active, |el| el.bg(t.bg_hover))
        .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
        .cursor_pointer()
        .child(label.into())
}

fn divider(t: Theme) -> gpui::Div {
    div().flex_none().w(px(1.0)).h(px(16.0)).bg(t.border)
}

fn rail_heading(label: &'static str, t: Theme) -> gpui::Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text_muted)
        .child(label)
}

fn rail_link(id: &'static str, label: &'static str, t: Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(6.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .text_xs()
        .text_color(t.accent)
        .hover(move |s| s.bg(t.bg_hover))
        .cursor_pointer()
        .child(label)
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.scheduled_edit_seq != self.local_edit_seq {
            self.scheduled_edit_seq = self.local_edit_seq;
            self.schedule_autosave(cx);
        }

        let t = self.theme;
        let active_modal = self.active_modal;
        self.window_w = f32::from(window.viewport_size().width);
        self.canvas_w = self.compute_canvas_width(self.window_w);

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
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                this.preview.zoom_in(this.canvas_w);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                this.preview.zoom_out(this.canvas_w);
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
            .on_action(cx.listener(|this, _: &OpenRecentLibrary, _, cx| {
                this.open_recent_library();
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
                this.toggle_sidebar();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TogglePreview, _, cx| {
                this.show_fields = !this.show_fields;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                let nothing_open = !this.kind_menu_open
                    && this.active_modal.is_none()
                    && !this.show_diagnostics;
                if nothing_open {
                    // Esc on the paper ends inline editing.
                    this.canvas.update(cx, |c, cx| c.deactivate(cx));
                    window.focus(&this.focus_handle, cx);
                } else {
                    this.dismiss_overlay();
                }
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.handle_modal_key_down(event, cx);
            }))
            .text_color(t.text_primary)
            .child(self.render_topbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .when(self.show_sidebar, |el| el.child(self.render_sidebar(cx)))
                    .child(self.canvas.clone())
                    .when(self.show_fields, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .w(px(FIELD_PANEL_W_PX))
                                .h_full()
                                .flex()
                                .border_l_1()
                                .border_color(t.border)
                                .child(self.editor.clone()),
                        )
                    }),
            )
            .when(self.show_diagnostics, |el| {
                el.child(render_diagnostics_drawer(
                    &self.diagnostics_state,
                    &self.diagnostics,
                    &self.document,
                    t,
                    |this, action, cx| {
                        this.handle_diagnostics_action(action, cx);
                        cx.notify();
                    },
                    cx,
                ))
            })
            .child(self.render_statusbar(cx))
            .when(self.kind_menu_open, |el| el.child(self.render_kind_menu(cx)))
            .when(active_modal == Some(ActiveModal::CommandPalette), |el| {
                el.child(render_command_palette(
                    &self.palette_state,
                    t,
                    |this, cx| {
                        this.active_modal = None;
                        cx.notify();
                    },
                    |this, action, cx| {
                        this.execute_palette_action(action, cx);
                        cx.notify();
                    },
                    cx,
                ))
            })
            .when(active_modal == Some(ActiveModal::RecentLibrary), |el| {
                el.child(self.render_recent_library_modal(cx))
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

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::Paragraph;

    fn sample_author() -> PersonRecord {
        PersonRecord {
            id: Uuid::new_v4(),
            first_name: "Jordan".into(),
            middle_initial: Some("A".into()),
            last_name: "Vance".into(),
            suffix: None,
            rank: Rank::Maj,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Squadron Commander".into(),
            org_symbol: "20 CS/CC".into(),
            org_name: Some("20TH COMMUNICATIONS SQUADRON".into()),
            street_address: None,
            city_state_zip: None,
            dsn_phone: Some("555-1234".into()),
            comm_phone: None,
            email: Some("jordan.vance@us.af.mil".into()),
            is_default_author: true,
            use_count: 1,
            last_used_at: Some(Utc::now()),
        }
    }

    #[test]
    fn startup_document_prefills_default_author_and_recovers_autosave() {
        let store = LocalStore::open_in_memory().unwrap();
        let author = sample_author();

        // Empty store -> fresh doc with default author pre-filled and persisted.
        let initial = startup_document(Some(&store), Some(&author));
        assert!(
            initial
                .signature
                .as_ref()
                .is_some_and(|s| s.name_line.contains("JORDAN A. VANCE"))
        );
        assert_eq!(store.list_documents().unwrap().len(), 1);

        // Saving a newer document makes startup open the most recent saved MFR.
        let mut newer = MfrDocument::new_mfr("Quarterly Training Plan");
        newer.paragraphs = vec![Paragraph::new(0, "Complete annual training by Friday.")];
        store.save_document(&newer).unwrap();
        let reopened = startup_document(Some(&store), Some(&author));
        assert_eq!(reopened.id, newer.id);

        // An unsaved crash-recovery autosave takes precedence on startup.
        let mut recovered = newer.clone();
        recovered.subject = "Quarterly Training Plan (Recovered)".into();
        store.save_autosave(&recovered).unwrap();
        let from_autosave = startup_document(Some(&store), Some(&author));
        assert_eq!(from_autosave.subject, "Quarterly Training Plan (Recovered)");
    }

    #[test]
    fn duplicate_and_search_library_documents_work() {
        let store = LocalStore::open_in_memory().unwrap();
        let mut doc = MfrDocument::new_mfr("Fuel Conservation Policy");
        doc.paragraphs = vec![Paragraph::new(0, "Reduce idle time on flightline vehicles.")];
        store.save_document(&doc).unwrap();

        let copy = duplicate_document(&doc);
        assert_ne!(copy.id, doc.id);
        assert_eq!(copy.subject, "Fuel Conservation Policy (Copy)");
        store.save_document(&copy).unwrap();

        let cached = store.list_documents().unwrap();
        assert_eq!(cached.len(), 2);

        let hits = search_library_documents(Some(&store), &cached, "flightline");
        assert_eq!(hits.len(), 2);

        // Fallback search without store
        let fallback_hits = search_library_documents(None, &cached, "Copy");
        assert_eq!(fallback_hits.len(), 1);
        assert_eq!(fallback_hits[0].id, copy.id);
    }

    #[test]
    fn live_mcp_sync_updates_clean_doc_and_preserves_dirty_edits() {
        let dir = std::env::temp_dir().join(format!("mfr-app-mcp-sync-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("shared.db");

        let app_store = LocalStore::open_path(&db_path).unwrap();
        let mcp_store = LocalStore::open_path(&db_path).unwrap();

        let mut active_doc = MfrDocument::new_mfr("Initial Subject");
        app_store.save_document(&active_doc).unwrap();

        let mut last_ver = app_store.data_version().unwrap();
        let mut recent = app_store.list_documents().unwrap();
        let mut people = app_store.list_personnel().unwrap();
        let mut templates = app_store.list_custom_templates().unwrap();

        // No external write -> Unchanged.
        assert_eq!(
            sync_from_store(
                &app_store,
                &mut last_ver,
                &mut active_doc,
                false,
                &mut recent,
                &mut people,
                &mut templates,
            ),
            ExternalSyncOutcome::Unchanged
        );

        // External MCP agent edits the active document + adds a new person -> live reload when clean.
        let mut mcp_edited = active_doc.clone();
        mcp_edited.subject = "Updated by MCP Agent".into();
        mcp_store.save_document(&mcp_edited).unwrap();
        mcp_store.upsert_person(&sample_author()).unwrap();

        assert_eq!(
            sync_from_store(
                &app_store,
                &mut last_ver,
                &mut active_doc,
                false,
                &mut recent,
                &mut people,
                &mut templates,
            ),
            ExternalSyncOutcome::UpdatedActiveDocument
        );
        assert_eq!(active_doc.subject, "Updated by MCP Agent");
        assert_eq!(people.len(), 1);

        // External MCP agent edits again while user has unsaved local edits -> NEVER clobber!
        active_doc.subject = "User Typing In Progress".into();
        let mut mcp_second = mcp_edited.clone();
        mcp_second.subject = "Conflicting MCP Write".into();
        mcp_store.save_document(&mcp_second).unwrap();

        assert_eq!(
            sync_from_store(
                &app_store,
                &mut last_ver,
                &mut active_doc,
                true,
                &mut recent,
                &mut people,
                &mut templates,
            ),
            ExternalSyncOutcome::PreservedLocalEdits
        );
        assert_eq!(active_doc.subject, "User Typing In Progress");

        // External MCP agent creates a brand new document -> appears in recent_documents.
        let mcp_new = MfrDocument::new_mfr("New MCP Draft");
        mcp_store.save_document(&mcp_new).unwrap();
        assert_eq!(
            sync_from_store(
                &app_store,
                &mut last_ver,
                &mut active_doc,
                true,
                &mut recent,
                &mut people,
                &mut templates,
            ),
            ExternalSyncOutcome::PreservedLocalEdits
        );
        assert!(recent.iter().any(|d| d.id == mcp_new.id));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
