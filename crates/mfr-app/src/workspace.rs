use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;
use web_time::Instant;

use chrono::Utc;
use gpui::{
    ClipboardItem, Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    MouseButton, PathPromptOptions, SharedString, Subscription, Task, Window, actions, div,
    prelude::*, px, rgba,
};
use mfr_core::{
    DocumentKind, LetterheadMode, MfrDocument, MfrFileEnvelope, PersonRecord, builtin_templates,
    to_title_case,
};
use mfr_layout::{LayoutMetrics, RenderedDocument, layout_document};
use mfr_lint::{
    Diagnostic, DiagnosticTarget, FixAction, apply_all_safe_fixes, apply_fix, lint_document,
    lint_summary,
};
use mfr_store::{AppSettings, CustomTemplate, LocalStore, SetupStatus};
use uuid::Uuid;

use crate::diagnostics::{
    DiagnosticsAction, DiagnosticsDrawerState, render_diagnostics_drawer,
};
use crate::editor::EditorPane;
use crate::landing::{LandingState, render_landing};
use crate::mfr_file::{
    default_mfr_directory, display_short_path, ensure_mfr_extension, is_supported_mfr_path,
    load_mfr_file, save_mfr_file, suggested_mfr_filename,
};
use crate::modals::export_sign::{ExportModalEvent, ExportSignModal, OpenExport};
use crate::modals::palette::{
    PaletteAction, PaletteState, build_mcp_config_json, render_command_palette,
    resolve_mcp_binary_path,
};
use crate::modals::people::{
    InsertTarget, PeopleModal, PeopleModalEvent, SignatureSlotsSummary, apply_person_to_document,
    has_unsaved_signature_person, person_draft_from_signature, rank_and_filter_people,
    swap_dual_signatures,
};
use crate::modals::settings::{SettingsModal, SettingsModalEvent, SettingsTab};
use crate::modals::setup::{SetupWizard, SetupWizardEvent};
use crate::modals::templates::{
    TemplateGalleryAction, TemplateGalleryMode, TemplateGalleryState,
    instantiate_builtin_with_author, instantiate_custom_with_author, render_template_gallery,
};
use crate::canvas::{Block, DocumentCanvas, next_letterhead_mode};
use crate::preview::{self, PreviewState, ToggleGuides, ZoomFit, ZoomIn, ZoomOut};
use crate::text_input::{InputColors, TextInput, TextInputEvent};
use crate::theme::{Theme, format_shortcut, render_footer_hint, render_keycap};

actions!(
    mfr_workspace,
    [
        GoHome,
        OpenSettings,
        OpenCommandPalette,
        OpenRecentLibrary,
        OpenTemplateGallery,
        OpenPeopleModal,
        SaveMfrFile,
        SaveMfrFileAs,
        OpenMfrFile,
        ToggleDiagnosticsDrawer,
        ToggleSidebar,
        TogglePreview,
        UndoDocument,
        RedoDocument,
        DismissOverlay,
    ]
);

/// Active top-level screen in the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceScreen {
    /// Sleek Landing / Home Page shown on app startup.
    #[default]
    Landing,
    /// Active document authoring view.
    Document,
}

/// Debounce interval for background auto-save after local edits.
const AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// Polling interval for SQLite `PRAGMA data_version` live MCP sync.
const MCP_SYNC_POLL_INTERVAL: Duration = Duration::from_millis(1500);
/// Width of the on-demand library rail.
const SIDEBAR_W_PX: f32 = 232.0;
/// Width of the on-demand structured field panel.
const FIELD_PANEL_W_PX: f32 = 440.0;
/// Height of the reworked document top navbar.
const TOPBAR_H_PX: f32 = 38.0;
/// Maximum number of document-wide undo/redo snapshots retained in memory.
const MAX_UNDO_STATES: usize = 50;
/// Rapid non-structural typing within this window coalesces into one undo step.
const UNDO_COALESCE_WINDOW: Duration = Duration::from_millis(800);

/// Popover menu currently open in the document top navbar (besides `kind_menu_open`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarMenu {
    Insert,
    Format,
    More,
}

/// Lightweight snapshot-based document undo/redo stack (bounded to `MAX_UNDO_STATES`).
pub struct DocumentHistory {
    undo_stack: Vec<MfrDocument>,
    redo_stack: Vec<MfrDocument>,
    baseline: MfrDocument,
    last_record_at: Option<Instant>,
}

impl DocumentHistory {
    pub fn new(initial: &MfrDocument) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            baseline: initial.clone(),
            last_record_at: None,
        }
    }

    pub fn reset(&mut self, doc: &MfrDocument) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.baseline = doc.clone();
        self.last_record_at = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Records a transition from the previous `baseline` to `current`.
    /// Structural changes always push a fresh snapshot; rapid typing within
    /// `UNDO_COALESCE_WINDOW` coalesces so `Cmd+Z` undoes whole editing bursts.
    pub fn record(&mut self, current: &MfrDocument) {
        self.record_at(current, Instant::now());
    }

    pub fn record_at(&mut self, current: &MfrDocument, now: Instant) {
        if doc_content_eq(&self.baseline, current) {
            return;
        }
        let structural = is_structural_change(&self.baseline, current);
        let timed_out = self
            .last_record_at
            .is_none_or(|prev| now.saturating_duration_since(prev) >= UNDO_COALESCE_WINDOW);

        if self.undo_stack.is_empty() || structural || timed_out {
            if self.undo_stack.len() >= MAX_UNDO_STATES {
                self.undo_stack.remove(0);
            }
            self.undo_stack.push(self.baseline.clone());
        }
        self.redo_stack.clear();
        self.baseline = current.clone();
        self.last_record_at = Some(now);
    }

    pub fn undo(&mut self, current: &MfrDocument) -> Option<MfrDocument> {
        let prev = self.undo_stack.pop()?;
        if self.redo_stack.len() >= MAX_UNDO_STATES {
            self.redo_stack.remove(0);
        }
        self.redo_stack.push(current.clone());
        self.baseline = prev.clone();
        self.last_record_at = None;
        Some(prev)
    }

    pub fn redo(&mut self, current: &MfrDocument) -> Option<MfrDocument> {
        let next = self.redo_stack.pop()?;
        if self.undo_stack.len() >= MAX_UNDO_STATES {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(current.clone());
        self.baseline = next.clone();
        self.last_record_at = None;
        Some(next)
    }
}

/// Compares two documents for content equality, ignoring `updated_at` timestamps.
fn doc_content_eq(a: &MfrDocument, b: &MfrDocument) -> bool {
    let mut a_norm = a.clone();
    let b_norm = b.clone();
    a_norm.updated_at = b_norm.updated_at;
    a_norm == b_norm
}

/// Returns true when the edit changes document structure or formatting settings
/// (kind, paragraph topology, optional blocks, letterhead/layout flags, etc.).
fn is_structural_change(prev: &MfrDocument, next: &MfrDocument) -> bool {
    prev.kind != next.kind
        || prev.paragraphs.len() != next.paragraphs.len()
        || prev
            .paragraphs
            .iter()
            .zip(next.paragraphs.iter())
            .any(|(a, b)| a.id != b.id || a.depth != b.depth)
        || prev.attention.is_some() != next.attention.is_some()
        || prev.from.is_some() != next.from.is_some()
        || prev.authority_line.is_some() != next.authority_line.is_some()
        || prev.signature.is_some() != next.signature.is_some()
        || prev.dual_signature_left.is_some() != next.dual_signature_left.is_some()
        || prev.references.len() != next.references.len()
        || prev.attachments.len() != next.attachments.len()
        || prev.courtesy_copies.len() != next.courtesy_copies.len()
        || prev.distribution.len() != next.distribution.len()
        || prev.indorsements.len() != next.indorsements.len()
        || prev.letterhead != next.letterhead
        || prev.date_format != next.date_format
        || prev.auto_margins != next.auto_margins
        || prev.auto_fit_font != next.auto_fit_font
        || prev.show_page_numbers_on_two_page != next.show_page_numbers_on_two_page
}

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
    let mut doc = instantiate_builtin_with_author("mfr-meeting", default_author);
    if let Some(s) = store {
        if let Ok(settings) = s.get_app_settings() {
            settings.apply_to_document(&mut doc);
        }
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
    pub screen: WorkspaceScreen,
    pub landing: LandingState,
    /// Optional on-disk `.mfr` file path associated with each document (hook for Tasker 25).
    pub document_file_paths: HashMap<Uuid, PathBuf>,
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
    /// Active top-bar popover menu (`Insert`, `Format`, or `More`).
    pub open_menu: Option<ToolbarMenu>,
    pub show_diagnostics: bool,
    pub document: MfrDocument,
    pub history: DocumentHistory,
    pub recent_documents: Vec<MfrDocument>,
    pub app_settings: AppSettings,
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
    pub settings_modal: Option<Entity<SettingsModal>>,
    _settings_modal_sub: Option<Subscription>,
    pub setup_wizard: Option<Entity<SetupWizard>>,
    _setup_wizard_sub: Option<Subscription>,
    /// The untouched starter document created on a fresh install (id, `updated_at`), replaced
    /// by a personalized one when setup finishes.
    pristine_starter: Option<(Uuid, chrono::DateTime<Utc>)>,
    people_status: Option<String>,
    /// Persistence / auto-save / live MCP sync state.
    doc_dirty: bool,
    local_edit_seq: u64,
    scheduled_edit_seq: u64,
    autosave_task: Option<Task<()>>,
    _sync_poll_task: Option<Task<()>>,
    _window_activation_sub: Option<Subscription>,
    last_data_version: i64,
    pub(crate) save_status: Option<String>,
    /// Optional structured field panel (Tasker 11), shown on demand beside the canvas.
    pub editor: Entity<EditorPane>,
    /// Paper-first WYSIWYG document canvas (Tasker 21).
    pub canvas: Entity<DocumentCanvas>,
    /// Google Docs-style inline document title (`SUBJECT:`) in the top bar.
    pub title_input: Entity<TextInput>,
    _title_subscriptions: Vec<Subscription>,
}

impl WorkspaceView {
    #[allow(dead_code)]
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_file(None, window, cx)
    }

    /// Launches the workspace on [`WorkspaceScreen::Landing`] by default, or opens directly
    /// into [`WorkspaceScreen::Document`] when an initial `.mfr` file path is supplied.
    pub fn new_with_file(
        initial_file: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Visual-verification / parity runs must never touch the user's real library.
        let store = if cfg!(feature = "parity") {
            LocalStore::open_in_memory()
        } else {
            LocalStore::open_default().or_else(|_| LocalStore::open_in_memory())
        }
        .ok();
        #[allow(unused_mut)] // only the screenshot build seeds a sample signer
        let mut cached_people = store
            .as_ref()
            .and_then(|s| s.list_personnel().ok())
            .unwrap_or_default();

        // Builds from before the setup wizard seeded a fake default author; drop it so those
        // installs get the wizard instead of signing memos as someone who doesn't exist.
        if let Some(i) = cached_people.iter().position(is_legacy_seed_author) {
            let seed = cached_people.remove(i);
            if let Some(s) = &store {
                let _ = s.delete_person(seed.id);
            }
        }

        // Screenshot runs use a sample signer so visual checks show realistic blocks; a real
        // install starts with no people at all until the user runs setup.
        #[cfg(feature = "parity")]
        if cached_people.is_empty() {
            let sample = screenshot_sample_author();
            if let Some(s) = &store {
                let _ = s.upsert_person(&sample);
            }
            cached_people.push(sample);
        }

        let mut app_settings = store
            .as_ref()
            .and_then(|s| s.get_app_settings().ok())
            .unwrap_or_default();
        let initial_theme = if app_settings.dark_mode {
            Theme::dark()
        } else {
            Theme::light()
        };

        let custom_templates = store
            .as_ref()
            .and_then(|s| s.list_custom_templates().ok())
            .unwrap_or_default();

        // Only an explicitly chosen default author pre-fills documents; never guess one.
        let default_author = cached_people.iter().find(|p| p.is_default_author);

        let mut document_file_paths = store
            .as_ref()
            .and_then(|s| s.list_document_file_paths().ok())
            .unwrap_or_default();
        let mut screen = WorkspaceScreen::Landing;
        let mut document = None;

        if let Some(path) = initial_file
            && let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(envelope) = MfrFileEnvelope::from_json(&raw)
        {
            let doc = envelope.document;
            if let Some(s) = &store {
                let _ = s.save_document(&doc);
                let _ = s.set_document_file_path(doc.id, Some(&path));
            }
            document_file_paths.insert(doc.id, path);
            document = Some(doc);
            screen = WorkspaceScreen::Document;
        }

        let fresh_install = document.is_none()
            && store.as_ref().is_some_and(|s| {
                s.load_latest_autosave().ok().flatten().is_none()
                    && s.list_documents().map(|d| d.is_empty()).unwrap_or(false)
            });
        let document = document.unwrap_or_else(|| startup_document(store.as_ref(), default_author));
        let pristine_starter = fresh_install.then_some((document.id, document.updated_at));

        // Installs from before the wizard existed that already chose a default author are
        // treated as set up rather than being re-prompted.
        if app_settings.setup_status == SetupStatus::NotStarted && default_author.is_some() {
            app_settings.setup_status = SetupStatus::Completed;
            if let Some(s) = &store {
                let _ = s.save_app_settings(&app_settings);
            }
        }

        // First launch: open the setup wizard (screenshot runs opt in with the `setup` state).
        if app_settings.setup_status == SetupStatus::NotStarted && !cfg!(feature = "parity") {
            cx.defer_in(window, |this: &mut Self, window, cx| this.open_setup_wizard(window, cx));
        }

        // Seed realistic recent documents for screenshot visual verification (in-memory store only).
        #[cfg(feature = "parity")]
        if let Some(s) = &store {
            seed_screenshot_library(s, default_author, &mut document_file_paths);
        }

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
        let title_input = cx.new(|cx| {
            TextInput::new(document.subject.clone(), cx).placeholder("Untitled MFR \u{2014} name this memo")
        });
        let title_focus = title_input.read(cx).focus_handle(cx);
        let title_subscriptions = vec![
            cx.subscribe_in(&title_input, window, |this, _, ev, window, cx| {
                if *ev == TextInputEvent::Enter {
                    this.commit_title(cx);
                    window.focus(&this.focus_handle, cx);
                }
            }),
            // Clicking away commits, like renaming a Google Doc.
            cx.on_blur(&title_focus, window, |this, _, cx| this.commit_title(cx)),
        ];
        let landing = LandingState::new(cx);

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

        let history = DocumentHistory::new(&document);
        #[cfg(not(target_family = "wasm"))]
        crate::updater::Updater::set_auto(app_settings.auto_update, cx);

        Self {
            screen,
            landing,
            document_file_paths,
            theme: initial_theme,
            show_sidebar: false,
            window_w: f32::from(window.viewport_size().width),
            canvas_w: f32::from(window.viewport_size().width),
            show_fields: false,
            kind_menu_open: false,
            open_menu: None,
            show_diagnostics: false,
            document,
            history,
            recent_documents,
            app_settings,
            cached_people,
            custom_templates,
            store,
            layout,
            rendered,
            diagnostics,
            editor,
            canvas,
            title_input,
            _title_subscriptions: title_subscriptions,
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
            settings_modal: None,
            _settings_modal_sub: None,
            setup_wizard: None,
            _setup_wizard_sub: None,
            pristine_starter,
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

    /// Applies the top-bar title to `document.subject` (AFH 33-337 Title Case, single-spaced)
    /// and persists immediately. No-op when nothing changed.
    pub fn commit_title(&mut self, cx: &mut Context<Self>) {
        let raw = self.title_input.read(cx).text().to_string();
        // Untouched (focus in, focus out): leave the saved subject exactly as it is.
        let title = if raw.trim() == self.document.subject.trim() {
            self.document.subject.clone()
        } else {
            normalize_title(&raw)
        };
        if title != self.document.subject {
            self.document.subject = title.clone();
            self.document.updated_at = Utc::now();
            self.recompute();
            self.flush_save_now();
        }
        self.title_input.update(cx, |i, cx| i.set_text(title, cx));
        cx.notify();
    }

    /// `Esc` while renaming: restore the saved title and leave the field.
    fn cancel_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let subject = self.document.subject.clone();
        self.title_input.update(cx, |i, cx| i.set_text(subject, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Inline-editable document title shown after the kind pill.
    fn render_title(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let focused = self.title_input.read(cx).focus_handle(cx).is_focused(window);
        div()
            .id("doc-title")
            .flex_1()
            .min_w(px(140.0))
            .max_w(px(420.0))
            .h(px(26.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(px(6.0))
            .border_1()
            .border_color(if focused {
                t.accent
            } else {
                gpui::transparent_black()
            })
            .when(focused, |el| el.bg(t.bg_input))
            .hover(move |s| {
                s.border_color(if focused { t.accent } else { t.border })
                    .bg(if focused { t.bg_input } else { t.bg_hover.opacity(0.45) })
            })
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .cursor_text()
            .line_height(px(18.0))
            .child(
                div()
                    .w_full()
                    .h(px(18.0))
                    .overflow_hidden()
                    .child(self.title_input.clone()),
            )
    }

    fn close_all_menus(&mut self) {
        self.kind_menu_open = false;
        self.open_menu = None;
    }

    fn deactivate_canvas_and_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.update(cx, |c, cx| c.deactivate(cx));
        self.close_all_menus();
        window.focus(&self.focus_handle, cx);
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
        self.canvas.update(cx, |c, cx| c.deactivate(cx));
        self.close_all_menus();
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
        let slots = SignatureSlotsSummary::from_document(&self.document);
        let modal = cx.new(|cx| PeopleModal::new(theme, people, target, unsaved_draft, slots, cx));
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
        self.canvas.update(cx, |c, cx| c.deactivate(cx));
        self.close_all_menus();
        let Some(sig) = self.document.signature.as_ref() else {
            self.open_people_modal(InsertTarget::Signature, window, cx);
            return;
        };
        let draft = person_draft_from_signature(sig, self.document.from.as_ref());
        let theme = self.theme;
        let people = self.cached_people.clone();
        let slots = SignatureSlotsSummary::from_document(&self.document);
        let modal = cx.new(|cx| PeopleModal::open_with_draft(theme, people, draft, slots, cx));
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
            PeopleModalEvent::InsertPerson {
                person,
                target,
                keep_open,
            } => {
                let status = apply_person_to_document(
                    &mut self.document,
                    person,
                    *target,
                    &self.cached_people,
                );
                self.record_person_use(person.id);
                self.recompute();
                self.people_status = Some(status.clone());
                if *keep_open {
                    let slots = SignatureSlotsSummary::from_document(&self.document);
                    if let Some(modal) = &self.people_modal {
                        modal.update(cx, |m, cx| {
                            m.sync_signature_slots(slots, Some(status));
                            cx.notify();
                        });
                    }
                    cx.notify();
                } else {
                    self.close_people_modal(window, cx);
                }
            }
            PeopleModalEvent::SwapSignatures => {
                if swap_dual_signatures(&mut self.document) {
                    self.recompute();
                    let msg = "Swapped Left and Right signature blocks.".to_string();
                    self.people_status = Some(msg.clone());
                    let slots = SignatureSlotsSummary::from_document(&self.document);
                    if let Some(modal) = &self.people_modal {
                        modal.update(cx, |m, cx| {
                            m.sync_signature_slots(slots, Some(msg));
                            cx.notify();
                        });
                    }
                    cx.notify();
                }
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
        self.history.record(&self.document);
        self.recompute_without_history();
    }

    /// Recomputes layout & lint and schedules debounced autosave without recording a new
    /// history snapshot (used during Undo/Redo). Keeps `save_status` calm without flickering
    /// `"Saving..."` on every keystroke.
    fn recompute_without_history(&mut self) {
        self.recompute_clean();
        self.doc_dirty = true;
        self.local_edit_seq = self.local_edit_seq.wrapping_add(1);
    }

    /// Undoes the last document-wide snapshot (`Cmd/Ctrl+Z` in `"Workspace"` context).
    pub fn undo_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != WorkspaceScreen::Document || self.active_modal.is_some() {
            return;
        }
        self.canvas.update(cx, |c, cx| c.deactivate(cx));
        self.close_all_menus();
        if let Some(prev) = self.history.undo(&self.document) {
            self.document = prev;
            self.document.updated_at = Utc::now();
            self.recompute_without_history();
            let subject = self.document.subject.clone();
            self.title_input.update(cx, |i, cx| i.set_text(subject, cx));
            self.save_status = Some("Undid change".into());
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// Redoes the last undone document-wide snapshot (`Cmd/Ctrl+Shift+Z` in `"Workspace"` context).
    pub fn redo_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != WorkspaceScreen::Document || self.active_modal.is_some() {
            return;
        }
        self.canvas.update(cx, |c, cx| c.deactivate(cx));
        self.close_all_menus();
        if let Some(next) = self.history.redo(&self.document) {
            self.document = next;
            self.document.updated_at = Utc::now();
            self.recompute_without_history();
            let subject = self.document.subject.clone();
            self.title_input.update(cx, |i, cx| i.set_text(subject, cx));
            self.save_status = Some("Redid change".into());
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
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
        if let Some(store) = &self.store {
            if let Ok(docs) = store.list_documents() {
                self.recent_documents = docs;
            }
            if let Ok(paths) = store.list_document_file_paths() {
                self.document_file_paths = paths;
            }
        }
    }

    /// Returns the bound native `.mfr` path for the currently active document, if any.
    pub fn active_file_path(&self) -> Option<&PathBuf> {
        self.document_file_paths.get(&self.document.id)
    }

    /// Returns the bound native `.mfr` path for `id`, if recorded.
    pub fn document_file_path(&self, id: Uuid) -> Option<&PathBuf> {
        self.document_file_paths.get(&id)
    }

    /// Persists a theme toggle into [`AppSettings`] and updates the active [`Theme`].
    pub fn set_dark_mode(&mut self, dark_mode: bool) {
        self.app_settings.dark_mode = dark_mode;
        self.theme = if dark_mode {
            Theme::dark()
        } else {
            Theme::light()
        };
        if let Some(store) = &self.store {
            let _ = store.save_app_settings(&self.app_settings);
        }
    }

    /// Opens the first-run setup wizard (also reachable from Settings, the command palette, and
    /// the landing-page banner until setup is finished).
    pub fn open_setup_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.update(cx, |c, cx| c.deactivate(cx));
        self.close_all_menus();
        self.active_modal = None;
        self.settings_modal = None;
        self._settings_modal_sub = None;
        let theme = self.theme;
        let settings = self.app_settings.clone();
        let existing = self.default_author().cloned();
        let wizard = cx.new(|cx| SetupWizard::new(theme, settings, existing.as_ref(), window, cx));
        let focus = wizard.read(cx).focus_handle(cx);
        let sub = cx.subscribe_in(&wizard, window, |this, _, event, window, cx| {
            this.handle_setup_wizard_event(event, window, cx);
        });
        self.setup_wizard = Some(wizard);
        self._setup_wizard_sub = Some(sub);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close_setup_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.setup_wizard = None;
        self._setup_wizard_sub = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn handle_setup_wizard_event(
        &mut self,
        event: &SetupWizardEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SetupWizardEvent::Later => {
                if self.app_settings.setup_status == SetupStatus::NotStarted {
                    self.app_settings.setup_status = SetupStatus::Deferred;
                    if let Some(store) = &self.store {
                        let _ = store.save_app_settings(&self.app_settings);
                    }
                }
            }
            SetupWizardEvent::Finished { person, settings } => {
                self.finish_setup((**person).clone(), settings.clone(), cx);
            }
        }
        self.close_setup_wizard(window, cx);
    }

    /// Saves the wizard's profile as the only default author, persists its settings, and
    /// personalizes the untouched first-run starter document.
    fn finish_setup(&mut self, person: PersonRecord, settings: AppSettings, cx: &mut Context<Self>) {
        if let Some(store) = &self.store {
            let _ = store.upsert_person(&person);
            let _ = store.set_default_author(person.id);
            let _ = store.save_app_settings(&settings);
        }
        for p in &mut self.cached_people {
            p.is_default_author = false;
        }
        // Re-running setup updates the existing default author in place.
        if let Some(existing) = self.cached_people.iter_mut().find(|p| p.id == person.id) {
            *existing = person.clone();
        } else {
            self.cached_people.push(person.clone());
        }
        self.app_settings = settings;
        self.theme = if self.app_settings.dark_mode { Theme::dark() } else { Theme::light() };

        let pristine = self
            .pristine_starter
            .take()
            .is_some_and(|(id, at)| id == self.document.id && at == self.document.updated_at);
        if pristine {
            let old_id = self.document.id;
            let mut doc = instantiate_builtin_with_author("mfr-meeting", Some(&person));
            self.app_settings.apply_to_document(&mut doc);
            if let Some(store) = &self.store {
                let _ = store.delete_document(old_id);
                let _ = store.save_document(&doc);
            }
            self.recent_documents.retain(|d| d.id != old_id);
            self.recent_documents.insert(0, doc.clone());
            let subject = doc.subject.clone();
            self.document = doc;
            self.history.reset(&self.document);
            self.doc_dirty = false;
            self.recompute_clean();
            self.title_input.update(cx, |i, cx| i.set_text(subject, cx));
        }
        self.sync_people_modal(cx);
    }

    /// Opens the Persistent Settings modal (`Cmd/Ctrl+,` or Settings gear button).
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_tab(SettingsTab::DefaultsHeader, window, cx);
    }

    /// Opens the Persistent Settings modal on a specific tab.
    pub fn open_settings_tab(
        &mut self,
        tab: SettingsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.canvas.update(cx, |c, cx| c.deactivate(cx));
        self.close_all_menus();
        self.active_modal = None;
        let theme = self.theme;
        let settings = self.app_settings.clone();
        let people = self.cached_people.clone();
        let active_path = self.active_file_path().cloned();
        let modal = cx.new(|cx| {
            SettingsModal::new(theme, settings, people, active_path, tab, window, cx)
        });
        let modal_focus = modal.read(cx).focus_handle(cx);
        let sub = cx.subscribe_in(&modal, window, |this, _modal, event, window, cx| {
            this.handle_settings_modal_event(event, window, cx);
        });
        self.settings_modal = Some(modal);
        self._settings_modal_sub = Some(sub);
        window.focus(&modal_focus, cx);
        cx.notify();
    }

    fn close_settings_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_modal = None;
        self._settings_modal_sub = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn sync_settings_modal(&self, cx: &mut Context<Self>) {
        if let Some(modal) = &self.settings_modal {
            let theme = self.theme;
            let settings = self.app_settings.clone();
            let people = self.cached_people.clone();
            let active_path = self.active_file_path().cloned();
            modal.update(cx, |m, cx| {
                m.sync_state(theme, settings, people, active_path, cx);
            });
        }
    }

    fn handle_settings_modal_event(
        &mut self,
        event: &SettingsModalEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SettingsModalEvent::Close => {
                self.close_settings_modal(window, cx);
            }
            SettingsModalEvent::SettingsChanged(new_settings) => {
                self.app_settings = new_settings.clone();
                self.theme = if self.app_settings.dark_mode {
                    Theme::dark()
                } else {
                    Theme::light()
                };
                if let Some(store) = &self.store {
                    let _ = store.save_app_settings(&self.app_settings);
                }
                #[cfg(not(target_family = "wasm"))]
                crate::updater::Updater::set_auto(self.app_settings.auto_update, cx);
                self.sync_people_modal(cx);
                cx.notify();
            }
            SettingsModalEvent::CheckForUpdates => {
                // The result appears in the banner above the workspace.
                self.close_settings_modal(window, cx);
                #[cfg(not(target_family = "wasm"))]
                crate::updater::Updater::check_now(true, cx);
            }
            SettingsModalEvent::ApplyDefaultsToCurrentDocument(settings) => {
                settings.apply_to_document(&mut self.document);
                self.recompute();
                self.flush_save_now();
                cx.notify();
            }
            SettingsModalEvent::SavePerson(person) => {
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
                    *existing = (**person).clone();
                } else {
                    self.cached_people.push((**person).clone());
                }
                self.sync_people_modal(cx);
                self.sync_settings_modal(cx);
                cx.notify();
            }
            SettingsModalEvent::DeletePerson(id) => {
                if let Some(store) = &self.store {
                    let _ = store.delete_person(*id);
                }
                self.cached_people.retain(|p| p.id != *id);
                self.sync_people_modal(cx);
                self.sync_settings_modal(cx);
                cx.notify();
            }
            SettingsModalEvent::SetDefaultAuthor(id) => {
                if let Some(store) = &self.store {
                    let _ = store.set_default_author(*id);
                }
                for p in &mut self.cached_people {
                    p.is_default_author = p.id == *id;
                }
                self.sync_people_modal(cx);
                self.sync_settings_modal(cx);
                cx.notify();
            }
            SettingsModalEvent::ImportPersonnelJson(json) => {
                if let Some(store) = &self.store {
                    if store.import_personnel_json(json).is_ok()
                        && let Ok(list) = store.list_personnel()
                    {
                        self.cached_people = list;
                    }
                } else if let Ok(list) = serde_json::from_str::<Vec<PersonRecord>>(json) {
                    for p in list {
                        if let Some(existing) = self.cached_people.iter_mut().find(|x| x.id == p.id)
                        {
                            *existing = p;
                        } else {
                            self.cached_people.push(p);
                        }
                    }
                }
                self.sync_people_modal(cx);
                self.sync_settings_modal(cx);
                cx.notify();
            }
            SettingsModalEvent::RunSetupWizard => {
                self.close_settings_modal(window, cx);
                self.open_setup_wizard(window, cx);
            }
            SettingsModalEvent::SaveMfrFile => {
                self.save_mfr_file(cx);
            }
            SettingsModalEvent::SaveMfrFileAs => {
                self.save_mfr_file_as(cx);
            }
            SettingsModalEvent::OpenMfrFile => {
                self.close_settings_modal(window, cx);
                self.open_mfr_file_dialog(window, cx);
            }
        }
    }

    /// Saves the active document to its bound `.mfr` file path, or opens a Save As dialog
    /// defaulting to `<slug>.mfr` on first save (`Cmd/Ctrl+S`).
    pub fn save_mfr_file(&mut self, cx: &mut Context<Self>) {
        if crate::platform::IS_WEB {
            // The browser library (localStorage) is the document's home; Save commits it now.
            self.document.updated_at = Utc::now();
            self.flush_save_now();
            self.save_status = Some("Saved in this browser".into());
            self.refresh_recent_documents();
            cx.notify();
            return;
        }
        if let Some(path) = self.active_file_path().cloned() {
            self.write_active_mfr_to_path(path, cx);
        } else {
            self.save_mfr_file_as(cx);
        }
    }

    /// Prompts for a `.mfr` destination path (`Cmd/Ctrl+Shift+S`) and writes the active document.
    pub fn save_mfr_file_as(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_family = "wasm")]
        {
            self.document.updated_at = Utc::now();
            self.flush_save_now();
            let name = suggested_mfr_filename(&self.document);
            let result = mfr_core::MfrFileEnvelope::new(self.document.clone())
                .to_json_pretty()
                .map_err(|e| format!("Could not serialize .mfr document: {e}"))
                .and_then(|json| crate::platform::download(&name, "application/json", json.as_bytes()));
            self.save_status = Some(match result {
                Ok(()) => format!("Downloaded {name}"),
                Err(e) => e,
            });
            cx.notify();
            return;
        }
        #[allow(unreachable_code)]
        let dir = default_mfr_directory(self.active_file_path().map(PathBuf::as_path));
        let suggested = suggested_mfr_filename(&self.document);
        let picker = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let chosen = match picker.await {
                Ok(Ok(Some(path))) => Some(ensure_mfr_extension(path)),
                _ => None,
            };
            if let Some(path) = chosen {
                let _ = this.update(cx, |ws, cx| {
                    ws.write_active_mfr_to_path(path, cx);
                });
            }
        })
        .detach();
    }

    fn write_active_mfr_to_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.document.updated_at = Utc::now();
        match save_mfr_file(&self.document, &path) {
            Ok(()) => {
                self.flush_save_now();
                if let Some(store) = &self.store {
                    let _ = store.set_document_file_path(self.document.id, Some(&path));
                }
                self.document_file_paths
                    .insert(self.document.id, path.clone());
                self.save_status = Some(format!("Saved {}", display_short_path(&path)));
                self.sync_settings_modal(cx);
                cx.notify();
            }
            Err(err) => {
                self.save_status = Some(err);
                cx.notify();
            }
        }
    }

    /// Prompts the user to pick a `.mfr` or `.mfr.json` file (`Cmd/Ctrl+O`) and opens it.
    pub fn open_mfr_file_dialog(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_family = "wasm")]
        {
            let picker = crate::platform::pick_file(cx, "Open .mfr Document", ".mfr,.json");
            cx.spawn(async move |this, cx| {
                let opened = match picker.await {
                    Ok(Some(file)) => String::from_utf8(file.bytes)
                        .map_err(|_| format!("{} is not a .mfr file", file.name))
                        .and_then(|raw| {
                            mfr_core::MfrFileEnvelope::from_json(&raw)
                                .map_err(|e| format!("Invalid .mfr file {}: {e}", file.name))
                        })
                        .map(|env| (env.document, file.name)),
                    Ok(None) => return,
                    Err(e) => Err(e),
                };
                let _ = this.update(cx, |ws, cx| match opened {
                    Ok((doc, name)) => ws.adopt_opened_document(doc, None, &name, cx),
                    Err(err) => {
                        ws.save_status = Some(err);
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }
        #[allow(unreachable_code)]
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open .mfr Document".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = match picker.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            if let Some(path) = chosen {
                let _ = this.update(cx, |ws, cx| {
                    ws.open_mfr_file_path(path, cx);
                });
            }
        })
        .detach();
    }

    /// Loads a `.mfr` / `.mfr.json` file from disk, registers its path in `LocalStore`,
    /// and makes it the active document in [`WorkspaceScreen::Document`].
    pub fn open_mfr_file_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !is_supported_mfr_path(&path) {
            self.save_status = Some(format!(
                "Unsupported file type: {} (expected .mfr or .mfr.json)",
                display_short_path(&path)
            ));
            cx.notify();
            return;
        }
        if self.doc_dirty {
            self.flush_save_now();
        }
        match load_mfr_file(&path) {
            Ok(doc) => {
                let label = display_short_path(&path);
                self.adopt_opened_document(doc, Some(path), &label, cx);
            }
            Err(err) => {
                self.save_status = Some(err);
                cx.notify();
            }
        }
    }

    /// Makes a document read from a `.mfr` file the active document: stores it in the library
    /// (bound to `path` on native) and switches to the editor.
    fn adopt_opened_document(
        &mut self,
        doc: MfrDocument,
        path: Option<PathBuf>,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        if self.doc_dirty {
            self.flush_save_now();
        }
        if let Some(store) = &self.store {
            let _ = store.save_document(&doc);
            if let Some(path) = &path {
                let _ = store.set_document_file_path(doc.id, Some(path));
            }
            let _ = store.clear_autosave(doc.id);
        }
        if let Some(path) = path {
            self.document_file_paths.insert(doc.id, path);
        }
        self.document = doc;
        self.history.reset(&self.document);
        self.screen = WorkspaceScreen::Document;
        self.highlighted_target = None;
        self.active_modal = None;
        self.doc_dirty = false;
        self.autosave_task = None;
        self.scheduled_edit_seq = self.local_edit_seq;
        self.save_status = Some(format!("Opened {label}"));
        self.recompute_clean();
        self.refresh_recent_documents();
        self.sync_settings_modal(cx);
        cx.notify();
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
                self.history.reset(&self.document);
                self.recompute_clean();
                self.save_status = Some(if crate::platform::IS_WEB { "Synced from another tab" } else { "Synced from MCP" }.into());
                self.sync_people_modal(cx);
                cx.notify();
            }
            ExternalSyncOutcome::PreservedLocalEdits => {
                self.save_status = Some(if crate::platform::IS_WEB { "Other-tab update deferred (unsaved local edits)" } else { "MCP update deferred (unsaved local edits)" }.into());
                self.sync_people_modal(cx);
                cx.notify();
            }
            ExternalSyncOutcome::RefreshedLibraryOnly => {
                self.save_status = Some(if crate::platform::IS_WEB { "Library synced from another tab" } else { "Library synced from MCP" }.into());
                self.sync_people_modal(cx);
                cx.notify();
            }
        }
    }

    /// Navigates back to the Landing Page, flushing any pending unsaved edits first.
    pub fn go_to_landing(&mut self, cx: &mut Context<Self>) {
        self.canvas.update(cx, |c, cx| c.deactivate(cx));
        self.close_all_menus();
        if self.doc_dirty {
            self.flush_save_now();
        }
        self.refresh_recent_documents();
        self.refresh_custom_templates();
        self.active_modal = None;
        self.show_diagnostics = false;
        self.screen = WorkspaceScreen::Landing;
        cx.notify();
    }

    /// Opens an already-loaded [`MfrDocument`] straight into [`WorkspaceScreen::Document`].
    /// Clean hook used by Landing Page actions, `.mfr` file open, and sibling Wave 5 views.
    pub fn open_document_in_workspace(&mut self, doc: MfrDocument) {
        self.document = doc;
        self.history.reset(&self.document);
        self.close_all_menus();
        self.highlighted_target = None;
        self.doc_dirty = false;
        self.autosave_task = None;
        self.scheduled_edit_seq = self.local_edit_seq;
        self.save_status = Some("Saved".into());
        self.active_modal = None;
        self.screen = WorkspaceScreen::Document;
        self.recompute_clean();
    }

    /// Applies persistent [`AppSettings`] (default letterhead/formatting) to newly
    /// created documents.
    pub fn apply_default_settings(&self, doc: &mut MfrDocument) {
        self.app_settings.apply_to_document(doc);
    }

    /// Returns the display filename for a document bound to an on-disk `.mfr` file, if any.
    pub fn file_name_for_document(&self, id: Uuid) -> Option<String> {
        self.document_file_paths
            .get(&id)
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
    }

    /// Toggles between dark and light UI themes and persists the choice.
    pub fn toggle_theme(&mut self) {
        self.set_dark_mode(!self.theme.is_dark);
    }

    /// Opens an existing document from the library, flushing any unsaved edits first.
    pub fn open_recent_document(&mut self, id: Uuid) {
        if self.document.id == id {
            self.active_modal = None;
            self.screen = WorkspaceScreen::Document;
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
            self.open_document_in_workspace(doc);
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
        self.open_document_in_workspace(copy);
        self.save_status = Some("Duplicated & saved".into());
        self.refresh_recent_documents();
    }

    /// Deletes a document from the library. If it was the active document, switches to the
    /// next most recent document or creates a fresh default-author MFR (when on Document screen).
    pub fn delete_recent_document(&mut self, id: Uuid) {
        if let Some(store) = &self.store {
            let _ = store.delete_document(id);
        }
        self.document_file_paths.remove(&id);
        self.recent_documents.retain(|d| d.id != id);
        if self.document.id == id {
            self.doc_dirty = false;
            self.autosave_task = None;
            if let Some(next) = self.recent_documents.first().cloned() {
                self.document = next;
            } else if self.screen == WorkspaceScreen::Document {
                let author = self.default_author().cloned();
                let mut fresh = instantiate_builtin_with_author("mfr-blank", author.as_ref());
                self.apply_default_settings(&mut fresh);
                if let Some(store) = &self.store {
                    let _ = store.save_document(&fresh);
                }
                self.document = fresh;
                self.refresh_recent_documents();
            }
            self.highlighted_target = None;
            self.history.reset(&self.document);
            self.scheduled_edit_seq = self.local_edit_seq;
            self.save_status = Some("Deleted".into());
            self.recompute_clean();
        }
    }

    /// Creates a new blank MFR pre-filled with the default author and persistent settings.
    pub fn create_new_document(&mut self) {
        if self.doc_dirty {
            self.flush_save_now();
        }
        let author = self.default_author().cloned();
        let mut fresh = instantiate_builtin_with_author("mfr-blank", author.as_ref());
        self.apply_default_settings(&mut fresh);
        if let Some(store) = &self.store {
            let _ = store.save_document(&fresh);
        }
        self.open_document_in_workspace(fresh);
        self.refresh_recent_documents();
    }

    pub fn open_recent_library(&mut self) {
        if self.doc_dirty {
            self.flush_save_now();
        }
        self.refresh_recent_documents();
        self.library_state.reset();
        self.close_all_menus();
        self.active_modal = Some(ActiveModal::RecentLibrary);
    }

    pub fn open_recent_library_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deactivate_canvas_and_focus(window, cx);
        self.open_recent_library();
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

    pub fn load_template(&mut self, template_id: &str) {
        if self.doc_dirty {
            self.flush_save_now();
        }
        let author = self.default_author().cloned();
        let mut doc = instantiate_builtin_with_author(template_id, author.as_ref());
        self.apply_default_settings(&mut doc);
        self.document = doc;
        self.history.reset(&self.document);
        self.close_all_menus();
        self.highlighted_target = None;
        self.screen = WorkspaceScreen::Document;
        self.recompute_clean();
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
        let mut doc = instantiate_custom_with_author(&tpl, author.as_ref());
        self.apply_default_settings(&mut doc);
        self.document = doc;
        self.history.reset(&self.document);
        self.close_all_menus();
        self.highlighted_target = None;
        self.screen = WorkspaceScreen::Document;
        self.recompute_clean();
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
        self.close_all_menus();
        self.palette_state.reset();
        self.active_modal = Some(ActiveModal::CommandPalette);
    }

    pub fn open_command_palette_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deactivate_canvas_and_focus(window, cx);
        self.open_command_palette();
    }

    pub fn open_template_gallery(&mut self) {
        self.close_all_menus();
        self.refresh_custom_templates();
        self.template_gallery_state.open_browse();
        self.active_modal = Some(ActiveModal::TemplateGallery);
    }

    pub fn open_template_gallery_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deactivate_canvas_and_focus(window, cx);
        self.open_template_gallery();
    }

    pub fn open_save_as_template(&mut self) {
        self.close_all_menus();
        self.refresh_custom_templates();
        let suggested = self.document.subject.clone();
        self.template_gallery_state.open_save(&suggested);
        self.active_modal = Some(ActiveModal::TemplateGallery);
    }

    pub fn open_save_as_template_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deactivate_canvas_and_focus(window, cx);
        self.open_save_as_template();
    }

    pub fn dismiss_overlay(&mut self) {
        if self.kind_menu_open || self.open_menu.is_some() {
            self.close_all_menus();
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
        self.canvas.update(cx, |c, cx| c.deactivate(cx));
        self.close_all_menus();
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

    fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_modal = None;
        match action {
            PaletteAction::OpenMfrFile => {
                self.open_mfr_file_dialog(window, cx);
                return;
            }
            PaletteAction::SaveMfrFile => {
                self.save_mfr_file(cx);
                return;
            }
            PaletteAction::SaveMfrFileAs => {
                self.save_mfr_file_as(cx);
                return;
            }
            PaletteAction::OpenPeopleModal => {
                self.open_people_modal(InsertTarget::Signature, window, cx);
                return;
            }
            PaletteAction::RunSetupWizard => {
                self.open_setup_wizard(window, cx);
                return;
            }
            PaletteAction::CheckForUpdates => {
                #[cfg(not(target_family = "wasm"))]
                crate::updater::Updater::check_now(true, cx);
                return;
            }
            PaletteAction::UndoDocument => {
                self.undo_document(window, cx);
                return;
            }
            PaletteAction::RedoDocument => {
                self.redo_document(window, cx);
                return;
            }
            PaletteAction::OpenRecentLibrary => {
                self.open_recent_library_in(window, cx);
                return;
            }
            PaletteAction::OpenTemplateGallery => {
                self.open_template_gallery_in(window, cx);
                return;
            }
            PaletteAction::SaveAsTemplate => {
                self.open_save_as_template_in(window, cx);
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
                self.document
                    .set_document_kind_with_roster(kind, author.as_ref(), &self.cached_people);
            }
            PaletteAction::SetLetterheadMode(mode) => {
                self.document.letterhead.mode = mode;
            }
            PaletteAction::CycleLetterheadMode => {
                self.document.letterhead.mode =
                    next_letterhead_mode(&self.document.letterhead.mode);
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
                self.set_dark_mode(!self.theme.is_dark);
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

    fn handle_modal_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                            self.execute_palette_action(action, window, cx);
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

    /// Sleek 38px document top navbar with 7 focused, high-utility controls:
    /// Home, DocumentKind pill, Editable Title, + Insert menu, Format menu,
    /// AFH 33-337 compliance pill, Export / Sign CTA + Settings + Utility menu.
    fn render_topbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let summary = lint_summary(&self.diagnostics);
        let lint_color = if summary.errors > 0 {
            t.error
        } else if summary.warnings > 0 {
            t.warning
        } else if summary.infos > 0 {
            t.accent
        } else {
            t.success
        };
        let issue_total = summary.errors + summary.warnings + summary.infos;
        let pill_text = if issue_total == 0 {
            "AFH 33-337 \u{2713}".to_string()
        } else {
            format!("AFH 33-337 \u{00b7} {issue_total}")
        };
        let insert_open = self.open_menu == Some(ToolbarMenu::Insert);
        let format_open = self.open_menu == Some(ToolbarMenu::Format);
        let more_open = self.open_menu == Some(ToolbarMenu::More);

        div()
            .flex_none()
            .h(px(TOPBAR_H_PX))
            .w_full()
            .px(px(10.0))
            .bg(t.bg_panel)
            .border_b_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .gap(px(6.0))
            // 1. Home icon button (28x28px)
            .child(
                topbar_icon_button("go-home", "\u{2190}", false, t).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.go_to_landing(cx);
                        cx.notify();
                    },
                )),
            )
            // 2. DocumentKind pill selector
            .child(
                div()
                    .id("kind-pill")
                    .flex_none()
                    .h(px(26.0))
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .bg(if self.kind_menu_open {
                        t.accent_soft()
                    } else {
                        t.bg_elevated
                    })
                    .border_1()
                    .border_color(if self.kind_menu_open {
                        t.accent_border()
                    } else {
                        t.border
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .text_color(if self.kind_menu_open {
                        t.accent
                    } else {
                        t.text_primary
                    })
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(t.bg_hover)
                            .border_color(t.border_strong())
                            .text_color(t.text_primary)
                    })
                    .child(kind_short_label(self.document.kind))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(t.text_muted)
                            .child("\u{25be}"),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        let next = !this.kind_menu_open;
                        this.deactivate_canvas_and_focus(window, cx);
                        this.kind_menu_open = next;
                        cx.notify();
                    })),
            )
            // 3. Editable Document Title (flex_1, 140..420px)
            .child(self.render_title(window, cx))
            .child(div().flex_1().min_w(px(6.0)))
            // 4. [+ Insert ▾] popover trigger
            .child(
                topbar_menu_button("insert-menu-btn", "+ Insert", insert_open, t).on_click(
                    cx.listener(|this, _, window, cx| {
                        let next = if this.open_menu == Some(ToolbarMenu::Insert) {
                            None
                        } else {
                            Some(ToolbarMenu::Insert)
                        };
                        this.deactivate_canvas_and_focus(window, cx);
                        this.open_menu = next;
                        cx.notify();
                    }),
                ),
            )
            // 5. [Format ▾] popover trigger
            .child(
                topbar_menu_button("format-menu-btn", "Format", format_open, t).on_click(
                    cx.listener(|this, _, window, cx| {
                        let next = if this.open_menu == Some(ToolbarMenu::Format) {
                            None
                        } else {
                            Some(ToolbarMenu::Format)
                        };
                        this.deactivate_canvas_and_focus(window, cx);
                        this.open_menu = next;
                        cx.notify();
                    }),
                ),
            )
            .child(div().mx(px(2.0)).child(divider(t)))
            // 6. [● AFH 33-337 ✓] compliance pill
            .child(
                div()
                    .id("compliance-pill")
                    .flex_none()
                    .h(px(26.0))
                    .px(px(9.0))
                    .rounded_full()
                    .bg(if self.show_diagnostics {
                        lint_color.opacity(0.18)
                    } else {
                        lint_color.opacity(0.10)
                    })
                    .border_1()
                    .border_color(if self.show_diagnostics {
                        lint_color.opacity(0.55)
                    } else {
                        lint_color.opacity(0.26)
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .text_color(if self.show_diagnostics || issue_total > 0 {
                        lint_color
                    } else {
                        t.text_primary
                    })
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(lint_color.opacity(0.18))
                            .border_color(lint_color.opacity(0.50))
                            .text_color(lint_color)
                    })
                    .child(div().flex_none().size(px(6.5)).rounded_full().bg(lint_color))
                    .child(pill_text)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_all_menus();
                        this.show_diagnostics = !this.show_diagnostics;
                        cx.notify();
                    })),
            )
            // 7. Prominent [Export / Sign] accent pill CTA + [⚙] Settings + [•••] Utility menu
            .child(
                div()
                    .id("open-export")
                    .flex_none()
                    .h(px(26.0))
                    .px(px(12.0))
                    .rounded_full()
                    .bg(t.accent)
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .whitespace_nowrap()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.on_accent)
                    .hover(|s| s.opacity(0.88))
                    .cursor_pointer()
                    .child("Export / Sign")
                    .on_click(cx.listener(|this, _, window, cx| this.open_export(window, cx))),
            )
            .child(
                topbar_icon_button("open-settings", "\u{2699}", false, t).on_click(cx.listener(
                    |this, _, window, cx| this.open_settings(window, cx),
                )),
            )
            .child(
                topbar_icon_button("more-menu-btn", "\u{22ef}", more_open, t).on_click(
                    cx.listener(|this, _, window, cx| {
                        let next = if this.open_menu == Some(ToolbarMenu::More) {
                            None
                        } else {
                            Some(ToolbarMenu::More)
                        };
                        this.deactivate_canvas_and_focus(window, cx);
                        this.open_menu = next;
                        cx.notify();
                    }),
                ),
            )
    }

    /// DocumentKind selector popover under the toolbar pill.
    fn render_kind_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let current = self.document.kind;
        popover_backdrop(
            "kind-menu-backdrop",
            cx,
            div()
                .id("kind-menu")
                .absolute()
                .top(px(TOPBAR_H_PX + 2.0))
                .left(px(44.0))
                .w(px(248.0))
                .p(px(5.0))
                .rounded(px(8.0))
                .bg(t.bg_elevated)
                .border_1()
                .border_color(t.border_strong())
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(popover_section_label("DOCUMENT TYPE", t))
                .children(DOCUMENT_KINDS.iter().enumerate().map(|(i, &kind)| {
                    let active = kind == current;
                    popover_check_row(
                        SharedString::from(format!("kind-option-{i}")),
                        kind.display_name(),
                        active,
                        None,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let author = this.default_author().cloned();
                        this.document.set_document_kind_with_roster(
                            kind,
                            author.as_ref(),
                            &this.cached_people,
                        );
                        this.document.updated_at = Utc::now();
                        this.kind_menu_open = false;
                        this.recompute();
                        cx.notify();
                    }))
                })),
        )
    }

    /// `[+ Insert ▾]` popover menu for body elements and optional AFH 33-337 sections.
    fn render_insert_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let doc = &self.document;
        let canvas = self.canvas.clone();
        let right_offset = 342.0;

        let next_ind_label = match doc.indorsements.len() + 1 {
            1 => "Indorsement (1st Ind)".to_string(),
            2 => "Indorsement (2nd Ind)".to_string(),
            3 => "Indorsement (3rd Ind)".to_string(),
            n => format!("Indorsement ({n}th Ind)"),
        };

        let block_row = |id: &'static str,
                         label: &'static str,
                         block: Block,
                         hint: Option<&'static str>,
                         enabled: bool| {
            let present = block.present(doc);
            let canvas_for_click = canvas.clone();
            let row = popover_item_row(id, label, present, hint.map(SharedString::from), enabled, t);
            if enabled {
                row.on_click(cx.listener(move |this, _, window, cx| {
                    this.close_all_menus();
                    if block.present(&this.document) {
                        this.focus_editor_field(block, cx);
                    } else {
                        canvas_for_click.update(cx, |c, cx| c.insert_block(block, window, cx));
                    }
                    cx.notify();
                }))
            } else {
                row
            }
        };

        let is_official = !doc.kind.omits_from_line();

        popover_backdrop(
            "insert-menu-backdrop",
            cx,
            div()
                .id("insert-menu")
                .absolute()
                .top(px(TOPBAR_H_PX + 2.0))
                .right(px(right_offset))
                .w(px(244.0))
                .p(px(5.0))
                .rounded(px(8.0))
                .bg(t.bg_elevated)
                .border_1()
                .border_color(t.border_strong())
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(popover_section_label("BODY", t))
                .child({
                    let c = canvas.clone();
                    popover_item_row("ins-para", "Paragraph", false, None, true, t).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.close_all_menus();
                            c.update(cx, |canvas, cx| canvas.add_paragraph(false, window, cx));
                            cx.notify();
                        }),
                    )
                })
                .child({
                    let c = canvas.clone();
                    popover_item_row("ins-subpara", "Subparagraph", false, Some("Tab".into()), true, t)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close_all_menus();
                            c.update(cx, |canvas, cx| canvas.add_paragraph(true, window, cx));
                            cx.notify();
                        }))
                })
                .child(
                    popover_item_row("ins-contact", "Contact Paragraph", false, None, true, t)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_all_menus();
                            apply_fix(&mut this.document, &FixAction::InsertContactTemplate);
                            this.document.updated_at = Utc::now();
                            this.recompute();
                            cx.notify();
                        })),
                )
                .child(popover_divider(t))
                .child(popover_section_label("HEADING & CLOSING", t))
                .child(block_row("ins-attn", "ATTENTION:", Block::Attention, None, true))
                .child(block_row(
                    "ins-from",
                    "FROM: (Official)",
                    Block::From,
                    if is_official { None } else { Some("Official") },
                    is_official,
                ))
                .child(block_row("ins-refs", "References", Block::References, None, true))
                .child(block_row(
                    "ins-auth",
                    "Authority Line",
                    Block::Authority,
                    if is_official { None } else { Some("Official") },
                    is_official,
                ))
                .child({
                    let c = canvas.clone();
                    popover_item_row(
                        "ins-sig",
                        "Signature Block",
                        doc.signature.is_some(),
                        None,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_all_menus();
                        c.update(cx, |canvas, cx| canvas.signature_action(window, cx));
                        cx.notify();
                    }))
                })
                .child(block_row(
                    "ins-dual-sig",
                    "Left Signature (Dual)",
                    Block::JuniorSignature,
                    None,
                    doc.signature.is_some(),
                ))
                .child(
                    popover_item_row(
                        "ins-indorsement",
                        next_ind_label,
                        !doc.indorsements.is_empty(),
                        None,
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_all_menus();
                        let office = this
                            .default_author()
                            .map(|a| a.org_symbol.clone())
                            .unwrap_or_else(|| "ORG/SYMBOL".to_string());
                        let recipient = this
                            .document
                            .memorandum_for
                            .first()
                            .cloned()
                            .unwrap_or_else(|| "NEXT OFFICE/SYMBOL".to_string());
                        this.document.add_indorsement(office, recipient);
                        this.recompute();
                        cx.notify();
                    })),
                )
                .child(block_row("ins-atch", "Attachments", Block::Attachments, None, true))
                .child(block_row("ins-cc", "cc:", Block::CourtesyCopies, None, true))
                .child(block_row(
                    "ins-dist",
                    "DISTRIBUTION:",
                    Block::Distribution,
                    None,
                    true,
                )),
        )
    }

    /// `[Format ▾]` popover menu: Letterhead radio + DAF Seal, Layout toggles, Panels.
    fn render_format_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let mode = &self.document.letterhead.mode;
        let right_offset = 264.0;

        popover_backdrop(
            "format-menu-backdrop",
            cx,
            div()
                .id("format-menu")
                .absolute()
                .top(px(TOPBAR_H_PX + 2.0))
                .right(px(right_offset))
                .w(px(252.0))
                .p(px(5.0))
                .rounded(px(8.0))
                .bg(t.bg_elevated)
                .border_1()
                .border_color(t.border_strong())
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(popover_section_label("LETTERHEAD", t))
                .child(
                    popover_check_row(
                        "fmt-lh-computer".into(),
                        "Computer-Generated",
                        *mode == LetterheadMode::ComputerGenerated,
                        None,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.document.letterhead.mode = LetterheadMode::ComputerGenerated;
                        this.document.updated_at = Utc::now();
                        this.recompute();
                        cx.notify();
                    })),
                )
                .child(
                    popover_check_row(
                        "fmt-lh-preprinted".into(),
                        "Pre-Printed Reserve",
                        *mode == LetterheadMode::PrePrintedReserve,
                        None,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.document.letterhead.mode = LetterheadMode::PrePrintedReserve;
                        this.document.updated_at = Utc::now();
                        this.recompute();
                        cx.notify();
                    })),
                )
                .child(
                    popover_check_row(
                        "fmt-lh-plain".into(),
                        "Plain Bond",
                        *mode == LetterheadMode::PlainBond,
                        None,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.document.letterhead.mode = LetterheadMode::PlainBond;
                        this.document.updated_at = Utc::now();
                        this.recompute();
                        cx.notify();
                    })),
                )
                .child(
                    popover_check_row(
                        "fmt-daf-seal".into(),
                        "DAF Seal",
                        self.document.letterhead.show_seal,
                        None,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.document.letterhead.show_seal = !this.document.letterhead.show_seal;
                        this.document.updated_at = Utc::now();
                        this.recompute();
                        cx.notify();
                    })),
                )
                .child(popover_divider(t))
                .child(popover_section_label("LAYOUT", t))
                .child(
                    popover_check_row(
                        "fmt-guides".into(),
                        "Margin Guides",
                        self.preview.show_guides,
                        Some(format_shortcut("Cmd/Ctrl+Shift+G")),
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.preview.show_guides = !this.preview.show_guides;
                        cx.notify();
                    })),
                )
                .child(
                    popover_check_row(
                        "fmt-auto-margins".into(),
                        "Auto Margins",
                        self.document.auto_margins,
                        None,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.document.auto_margins = !this.document.auto_margins;
                        this.document.updated_at = Utc::now();
                        this.recompute();
                        cx.notify();
                    })),
                )
                .child(
                    popover_check_row(
                        "fmt-auto-fit".into(),
                        "Auto-Fit Font",
                        self.document.auto_fit_font,
                        None,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.document.auto_fit_font = !this.document.auto_fit_font;
                        this.document.updated_at = Utc::now();
                        this.recompute();
                        cx.notify();
                    })),
                )
                .child(
                    popover_check_row(
                        "fmt-two-page".into(),
                        "2-Page Numbers",
                        self.document.show_page_numbers_on_two_page,
                        None,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.document.show_page_numbers_on_two_page =
                            !this.document.show_page_numbers_on_two_page;
                        this.document.updated_at = Utc::now();
                        this.recompute();
                        cx.notify();
                    })),
                )
                .child(popover_divider(t))
                .child(popover_section_label("PANELS", t))
                .child(
                    popover_check_row(
                        "fmt-rail".into(),
                        "Library Rail",
                        self.show_sidebar,
                        Some(format_shortcut("Cmd/Ctrl+B")),
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_sidebar();
                        cx.notify();
                    })),
                )
                .child(
                    popover_check_row(
                        "fmt-fields".into(),
                        "Field Panel",
                        self.show_fields,
                        Some(format_shortcut("Cmd/Ctrl+\\")),
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_fields = !this.show_fields;
                        cx.notify();
                    })),
                ),
        )
    }

    /// `[•••]` utility menu anchored at the top-right: Undo/Redo, Save/Open, People, Theme, Settings.
    fn render_more_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let can_undo = self.history.can_undo();
        let can_redo = self.history.can_redo();
        let theme_label = if t.is_dark {
            "Switch to Light Theme"
        } else {
            "Switch to Dark Theme"
        };

        popover_backdrop(
            "more-menu-backdrop",
            cx,
            div()
                .id("more-menu")
                .absolute()
                .top(px(TOPBAR_H_PX + 2.0))
                .right(px(10.0))
                .w(px(236.0))
                .p(px(5.0))
                .rounded(px(8.0))
                .bg(t.bg_elevated)
                .border_1()
                .border_color(t.border_strong())
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    popover_item_row(
                        "more-undo",
                        "Undo",
                        false,
                        Some(format_shortcut("Cmd/Ctrl+Z").into()),
                        can_undo,
                        t,
                    )
                    .when(can_undo, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| {
                            this.undo_document(window, cx);
                        }))
                    }),
                )
                .child(
                    popover_item_row(
                        "more-redo",
                        "Redo",
                        false,
                        Some(format_shortcut("Cmd/Ctrl+Shift+Z").into()),
                        can_redo,
                        t,
                    )
                    .when(can_redo, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| {
                            this.redo_document(window, cx);
                        }))
                    }),
                )
                .child(popover_divider(t))
                .child(
                    popover_item_row(
                        "more-save",
                        "Save .mfr",
                        false,
                        Some(format_shortcut("Cmd/Ctrl+S").into()),
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_all_menus();
                        this.save_mfr_file(cx);
                        cx.notify();
                    })),
                )
                .child(
                    popover_item_row(
                        "more-save-as",
                        "Save As\u{2026}",
                        false,
                        Some(format_shortcut("Cmd/Ctrl+Shift+S").into()),
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_all_menus();
                        this.save_mfr_file_as(cx);
                        cx.notify();
                    })),
                )
                .child(
                    popover_item_row(
                        "more-open",
                        "Open .mfr\u{2026}",
                        false,
                        Some(format_shortcut("Cmd/Ctrl+O").into()),
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_all_menus();
                        this.open_mfr_file_dialog(window, cx);
                    })),
                )
                .child(
                    popover_item_row(
                        "more-library",
                        "Recent Library\u{2026}",
                        false,
                        Some(format_shortcut("Cmd/Ctrl+Shift+O").into()),
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_recent_library_in(window, cx);
                        cx.notify();
                    })),
                )
                .child(popover_divider(t))
                .child(
                    popover_item_row(
                        "more-people",
                        "People / Signatures\u{2026}",
                        false,
                        Some(format_shortcut("Cmd/Ctrl+Shift+P").into()),
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_people_modal(InsertTarget::Signature, window, cx);
                    })),
                )
                .child(
                    popover_item_row(
                        "more-palette",
                        "Command Palette\u{2026}",
                        false,
                        Some(format_shortcut("Cmd/Ctrl+K").into()),
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_command_palette_in(window, cx);
                        cx.notify();
                    })),
                )
                .child(popover_divider(t))
                .child(
                    popover_item_row("more-theme", theme_label, false, None, true, t).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.close_all_menus();
                            this.toggle_theme();
                            this.sync_people_modal(cx);
                            this.sync_settings_modal(cx);
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    popover_item_row(
                        "more-settings",
                        "Settings\u{2026}",
                        false,
                        Some(format_shortcut("Cmd/Ctrl+,").into()),
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings(window, cx);
                    })),
                ),
        )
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
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.open_recent_library_in(window, cx);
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
                        let mut subtitle = format!(
                            "{} · {}",
                            doc.formatted_date(),
                            doc.kind.display_name()
                        );
                        if let Some(path) = self.document_file_path(id)
                            && let Some(name) = path.file_name().and_then(|n| n.to_str())
                        {
                            subtitle.push_str(&format!(" · {name}"));
                        }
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
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_template_gallery_in(window, cx);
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
                            .py(px(8.0))
                            .bg(t.bg_panel)
                            .border_t_1()
                            .border_color(t.border_subtle())
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(render_footer_hint("\u{2191}\u{2193}", "Navigate", t))
                                    .child(render_footer_hint("\u{21b5}", "Open", t))
                                    .child(render_footer_hint("Esc", "Close", t)),
                            )
                            .child(render_keycap(format_shortcut("Cmd/Ctrl+Shift+O"), t)),
                    ),
            )
    }

    /// Minimal 24px status strip: document facts on the left, calm save status + Zoom (`− Fit +`) on the right.
    /// Strip above the workspace: "update installed, restart" (always) and the progress /
    /// result of a check the user started (Settings or the command palette).
    #[cfg(not(target_family = "wasm"))]
    fn render_update_banner(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        use crate::updater::{UpdateState, Updater};
        let t = self.theme;
        let state = Updater::banner(cx)?;
        let (message, error, ready) = match &state {
            UpdateState::Idle => return None,
            UpdateState::Checking => ("Checking for updates…".to_string(), false, false),
            UpdateState::UpToDate => (
                format!("MFR Studio {} is up to date.", crate::updater::CURRENT_VERSION),
                false,
                false,
            ),
            UpdateState::Downloading(v) => (format!("Downloading MFR Studio {v}…"), false, false),
            UpdateState::Ready(v) => (
                format!("MFR Studio {v} is installed. Restart to begin using it."),
                false,
                true,
            ),
            UpdateState::Failed(err) => (format!("Couldn't update: {err}"), true, false),
        };
        let busy = matches!(state, UpdateState::Checking | UpdateState::Downloading(_));
        Some(
            div()
                .id("update-banner")
                .flex_none()
                .w_full()
                .px_4()
                .py(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .bg(if error { t.error.opacity(0.14) } else { t.accent.opacity(0.14) })
                .border_b_1()
                .border_color(if error { t.error.opacity(0.4) } else { t.accent.opacity(0.4) })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(t.text_primary)
                        .child(message),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(ready, |el| {
                            el.child(
                                crate::modals::settings::primary_button(
                                    "update-restart",
                                    "Restart Now",
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.flush_save_now();
                                    Updater::restart(cx);
                                })),
                            )
                        })
                        .when(!busy, |el| {
                            el.child(
                                crate::modals::settings::secondary_button(
                                    "update-dismiss",
                                    if ready { "Later" } else { "Dismiss" },
                                    t,
                                )
                                .on_click(cx.listener(|_, _, _, cx| Updater::dismiss(cx))),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    #[cfg(target_family = "wasm")]
    fn render_update_banner(&self, _cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        None
    }

    fn render_statusbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let pages = self.layout.page_count;
        let sep = move || div().flex_none().text_color(t.text_muted.opacity(0.45)).child("\u{00b7}");
        let editing = self.canvas.read(cx).active_block().map(|b| b.label());
        let m = self.layout.margins;
        let pct = self.preview.effective_percent(self.canvas_w);
        let fit = self.preview.zoom == preview::Zoom::Fit;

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
                    .when_some(self.active_file_path(), |el, path| {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(str::to_string)
                            .unwrap_or_else(|| display_short_path(path));
                        el.child(sep()).child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(t.text_primary)
                                .child(name),
                        )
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
                        el.child(div().text_color(t.text_muted).child(msg.clone()))
                            .child(sep())
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("zoom-out")
                                    .w(px(20.0))
                                    .h(px(18.0))
                                    .rounded(px(4.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(t.text_muted)
                                    .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                                    .cursor_pointer()
                                    .child("\u{2212}")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.preview.zoom_out(this.canvas_w);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("zoom-fit")
                                    .h(px(18.0))
                                    .min_w(px(34.0))
                                    .px(px(4.0))
                                    .rounded(px(4.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(t.text_muted)
                                    .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                                    .cursor_pointer()
                                    .child(if fit { "Fit".to_string() } else { format!("{pct}%") })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.preview.zoom = preview::Zoom::Fit;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("zoom-in")
                                    .w(px(20.0))
                                    .h(px(18.0))
                                    .rounded(px(4.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(t.text_muted)
                                    .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                                    .cursor_pointer()
                                    .child("+")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.preview.zoom_in(this.canvas_w);
                                        cx.notify();
                                    })),
                            ),
                    ),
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

/// Top-bar title → `SUBJECT:` text: collapses whitespace and applies AFH 33-337 Title Case.
pub fn normalize_title(raw: &str) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() { normalized } else { to_title_case(&normalized) }
}

fn kind_short_label(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::MfrSeparatePage => "MFR",
        DocumentKind::MfrExplanatoryNote => "MFR Note",
        DocumentKind::MfrCompactNote => "MR:",
        DocumentKind::OfficialMemo => "Official Memo",
        DocumentKind::InTurnMemo => "IN TURN",
        DocumentKind::IndorsementMemo => "Indorsement",
        DocumentKind::DecisionMemo => "Decision Memo",
    }
}

/// Crisp 28x28px icon button for the reworked top navbar (Home, Settings, More).
fn topbar_icon_button(
    id: &'static str,
    glyph: &'static str,
    active: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(28.0))
        .rounded(px(6.0))
        .when(active, |el| el.bg(t.accent_soft()))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(14.0))
        .text_color(if active { t.accent } else { t.text_muted })
        .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
        .cursor_pointer()
        .child(glyph)
}

/// Clean top-bar dropdown trigger (`+ Insert ▾`, `Format ▾`).
fn topbar_menu_button(
    id: &'static str,
    label: &'static str,
    open: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(26.0))
        .px(px(9.0))
        .rounded(px(6.0))
        .when(open, |el| {
            el.bg(t.accent_soft())
                .border_1()
                .border_color(t.accent_border())
        })
        .flex()
        .items_center()
        .gap(px(4.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .text_color(if open { t.accent } else { t.text_primary })
        .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
        .cursor_pointer()
        .child(label)
        .child(
            div()
                .text_size(px(10.0))
                .text_color(if open { t.accent } else { t.text_muted })
                .child("\u{25be}"),
        )
}

fn popover_backdrop(
    id: &'static str,
    cx: &mut Context<WorkspaceView>,
    menu: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.close_all_menus();
                cx.notify();
            }),
        )
        .child(menu)
}

fn popover_section_label(label: &'static str, t: Theme) -> gpui::Div {
    div()
        .px(px(8.0))
        .pt(px(4.0))
        .pb(px(3.0))
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text_muted.opacity(0.8))
        .child(label)
}

fn popover_divider(t: Theme) -> gpui::Div {
    div().my(px(4.0)).mx(px(4.0)).h(px(1.0)).bg(t.border_subtle())
}

fn popover_check_row(
    id: SharedString,
    label: impl Into<SharedString>,
    checked: bool,
    shortcut: Option<String>,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(27.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .text_xs()
        .text_color(if checked { t.accent } else { t.text_primary })
        .when(checked, |el| el.bg(t.accent.opacity(0.10)))
        .hover(move |s| s.bg(t.bg_hover))
        .cursor_pointer()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .w(px(12.0))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.accent)
                        .child(if checked { "\u{2713}" } else { "" }),
                )
                .child(label.into()),
        )
        .when_some(shortcut, |el, sc| {
            el.child(
                div()
                    .text_size(px(10.5))
                    .text_color(t.text_muted)
                    .child(sc),
            )
        })
}

fn popover_item_row(
    id: &'static str,
    label: impl Into<SharedString>,
    present: bool,
    hint: Option<SharedString>,
    enabled: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    let mut el = div()
        .id(id)
        .h(px(27.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .text_xs()
        .text_color(if !enabled {
            t.text_muted.opacity(0.45)
        } else {
            t.text_primary
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .w(px(12.0))
                        .text_size(px(11.0))
                        .text_color(t.accent)
                        .child(if present { "\u{2713}" } else { "" }),
                )
                .child(label.into()),
        );
    if let Some(h) = hint {
        el = el.child(
            div()
                .text_size(px(10.5))
                .text_color(t.text_muted.opacity(if enabled { 0.85 } else { 0.45 }))
                .child(h),
        );
    }
    if enabled {
        el = el.hover(move |s| s.bg(t.bg_hover)).cursor_pointer();
    }
    el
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
        // Safety net against P0 modal focus leaks even if an overlay was opened without `window`:
        if active_modal.is_some() && self.canvas.read(cx).active_block().is_some() {
            self.canvas.update(cx, |c, cx| c.deactivate(cx));
            window.focus(&self.focus_handle, cx);
        }
        self.window_w = f32::from(window.viewport_size().width);
        self.canvas_w = self.compute_canvas_width(self.window_w);

        // Keep the top-bar title in step with SUBJECT: edits on the paper, templates, MCP sync.
        let title_focused = self.title_input.read(cx).focus_handle(cx).is_focused(window);
        let subject = (!title_focused).then(|| self.document.subject.clone());
        let title_colors = InputColors {
            placeholder: t.text_muted.opacity(0.7),
            cursor: t.accent,
            selection: t.accent.opacity(0.28),
        };
        self.title_input.update(cx, |i, cx| {
            i.set_colors(title_colors, cx);
            if let Some(subject) = subject {
                i.set_text(subject, cx);
            }
        });

        div()
            .id("workspace-root")
            .relative()
            .size_full()
            .bg(t.bg_app)
            .font_family(crate::platform::fonts::ui())
            .flex()
            .flex_col()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &GoHome, _, cx| {
                this.go_to_landing(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.open_settings(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenPeopleModal, window, cx| {
                this.open_people_modal(InsertTarget::Signature, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveMfrFile, _, cx| {
                this.save_mfr_file(cx);
            }))
            .on_action(cx.listener(|this, _: &SaveMfrFileAs, _, cx| {
                this.save_mfr_file_as(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenMfrFile, window, cx| {
                this.open_mfr_file_dialog(window, cx);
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
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                this.open_command_palette_in(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenRecentLibrary, window, cx| {
                this.open_recent_library_in(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenTemplateGallery, window, cx| {
                this.open_template_gallery_in(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &UndoDocument, window, cx| {
                this.undo_document(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RedoDocument, window, cx| {
                this.redo_document(window, cx);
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
                if this.title_input.read(cx).focus_handle(cx).is_focused(window) {
                    this.cancel_title(window, cx);
                    return;
                }
                let nothing_open = !this.kind_menu_open
                    && this.open_menu.is_none()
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
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_modal_key_down(event, window, cx);
            }))
            .text_color(t.text_primary)
            .children(self.render_update_banner(cx))
            .child(match self.screen {
                WorkspaceScreen::Landing => {
                    render_landing(self, window, cx).into_any_element()
                }
                WorkspaceScreen::Document => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(self.render_topbar(window, cx))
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
                    .into_any_element(),
            })
            .when(
                self.kind_menu_open && self.screen == WorkspaceScreen::Document,
                |el| el.child(self.render_kind_menu(cx)),
            )
            .when(
                self.open_menu == Some(ToolbarMenu::Insert)
                    && self.screen == WorkspaceScreen::Document,
                |el| el.child(self.render_insert_menu(cx)),
            )
            .when(
                self.open_menu == Some(ToolbarMenu::Format)
                    && self.screen == WorkspaceScreen::Document,
                |el| el.child(self.render_format_menu(cx)),
            )
            .when(
                self.open_menu == Some(ToolbarMenu::More)
                    && self.screen == WorkspaceScreen::Document,
                |el| el.child(self.render_more_menu(cx)),
            )
            .when(active_modal == Some(ActiveModal::CommandPalette), |el| {
                el.child(render_command_palette(
                    &self.palette_state,
                    t,
                    |this, cx| {
                        this.active_modal = None;
                        cx.notify();
                    },
                    |this, action, window, cx| {
                        this.execute_palette_action(action, window, cx);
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
            .when_some(self.settings_modal.clone(), |el, modal| el.child(modal))
            .when_some(self.setup_wizard.clone(), |el, wizard| el.child(wizard))
    }
}

impl Focusable for WorkspaceView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// The placeholder author older builds inserted on first launch (Capt Bestin D. Blue, ACSC/CCS).
fn is_legacy_seed_author(p: &PersonRecord) -> bool {
    p.first_name == "Bestin"
        && p.last_name == "Blue"
        && p.org_symbol == "ACSC/CCS"
        && p.email.as_deref() == Some("bestin.blue@us.af.mil")
}

/// Sample signer for screenshot runs only (in-memory store).
#[cfg(feature = "parity")]
fn screenshot_sample_author() -> PersonRecord {
    PersonRecord {
        id: Uuid::new_v4(),
        first_name: "Bestin".into(),
        middle_initial: Some("D".into()),
        last_name: "Blue".into(),
        suffix: None,
        rank: mfr_core::Rank::Capt,
        custom_rank: None,
        branch: mfr_core::Branch::USAF,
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
    }
}

#[cfg(feature = "parity")]
fn seed_screenshot_library(
    store: &LocalStore,
    default_author: Option<&PersonRecord>,
    file_paths: &mut HashMap<Uuid, PathBuf>,
) {
    use chrono::Duration;
    use mfr_core::Paragraph;

    let now = Utc::now();

    let mut d4 = instantiate_builtin_with_author("mfr-policy-waiver", default_author);
    d4.subject = "waiver request for badge renewal window".into();
    d4.paragraphs = vec![Paragraph::new(
        0,
        "Request a 30-day administrative waiver pending local security badge printer repair.",
    )];
    d4.updated_at = now - Duration::days(3);
    let _ = store.save_document(&d4);

    let mut d3 = instantiate_builtin_with_author("in-turn-memo", default_author);
    d3.subject = "Wing Communications Maintenance Window Coordination".into();
    d3.memorandum_for = vec!["20 OG/CC".into(), "20 MXG/CC".into(), "20 MSG/CC".into()];
    d3.paragraphs = vec![
        Paragraph::new(
            0,
            "Coordinate scheduled fiber maintenance on Saturday from 0600 to 1000 local.",
        ),
        Paragraph::new(
            0,
            "Point of contact is Capt Bestin D. Blue, DSN 493-5555 or bestin.blue@us.af.mil.",
        ),
    ];
    d3.updated_at = now - Duration::days(1);
    let _ = store.save_document(&d3);

    let mut d2 = instantiate_builtin_with_author("official-memo", default_author);
    d2.subject = "Request for Temporary Duty Funding Approval".into();
    d2.memorandum_for = vec!["20 FW/FM".into()];
    d2.paragraphs = vec![
        Paragraph::new(
            0,
            "Request approval of TDY funding for two personnel to attend the Air Force Cyber Operations Symposium.",
        ),
        Paragraph::new(
            0,
            "If you have any questions, contact Capt Bestin D. Blue at DSN 493-5555 or bestin.blue@us.af.mil.",
        ),
    ];
    d2.updated_at = now - Duration::hours(3);
    let _ = store.save_document(&d2);
    file_paths.insert(d2.id, PathBuf::from("tdy_funding_request.mfr"));

    let mut d1 = instantiate_builtin_with_author("mfr-meeting", default_author);
    d1.subject = "Quarterly Readiness Review and Flightline Tasking".into();
    d1.paragraphs = vec![
        Paragraph::new(
            0,
            "Purpose: Record key decisions and suspenses from the Q4 squadron readiness review.",
        ),
        Paragraph::new(
            0,
            "Action Items: All flight commanders will submit updated qualification rosters by 18 December 2026.",
        ),
    ];
    d1.updated_at = now - Duration::minutes(14);
    let _ = store.save_document(&d1);
    file_paths.insert(d1.id, PathBuf::from("q4_readiness_review.mfr"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::{Branch, Paragraph, Rank};

    fn sample_author() -> PersonRecord {
        PersonRecord {
            id: Uuid::new_v4(),
            first_name: "Jordan".into(),
            middle_initial: Some("A".into()),
            last_name: "Vance".into(),
            suffix: None,
            rank: Rank::Maj,
            custom_rank: None,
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
    fn top_bar_title_normalizes_to_title_case() {
        assert_eq!(normalize_title("  request   for leave approval "), "Request for Leave Approval");
        assert_eq!(normalize_title("   "), "");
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

    #[test]
    fn document_history_tracks_undo_redo_coalescing_and_capacity() {
        let base = MfrDocument::new_mfr("Initial Subject");
        let mut history = DocumentHistory::new(&base);
        let t0 = Instant::now();

        assert!(!history.can_undo());
        assert!(!history.can_redo());

        // Rapid non-structural typing within coalesce window collapses into 1 undo step.
        let mut doc = base.clone();
        doc.subject = "Initial Subject A".into();
        history.record_at(&doc, t0);
        doc.subject = "Initial Subject AB".into();
        history.record_at(&doc, t0 + Duration::from_millis(120));
        assert!(history.can_undo());

        // Structural change (DocumentKind switch) always creates a distinct undo entry.
        doc.set_document_kind(DocumentKind::OfficialMemo, None);
        history.record_at(&doc, t0 + Duration::from_millis(200));

        // Undo restores the pre-kind-switch state.
        let after_undo_1 = history.undo(&doc).expect("should undo kind switch");
        assert_eq!(after_undo_1.kind, DocumentKind::MfrSeparatePage);
        assert_eq!(after_undo_1.subject, "Initial Subject AB");
        assert!(history.can_redo());

        // Second undo restores the initial baseline before the coalesced typing burst.
        let after_undo_2 = history.undo(&after_undo_1).expect("should undo typing burst");
        assert_eq!(after_undo_2.subject, "Initial Subject");
        assert!(!history.can_undo());

        // Redo walks forward cleanly.
        let after_redo = history.redo(&after_undo_2).expect("should redo typing burst");
        assert_eq!(after_redo.subject, "Initial Subject AB");

        // Capacity stays bounded at MAX_UNDO_STATES.
        let mut cur = base.clone();
        history.reset(&cur);
        for i in 0..(MAX_UNDO_STATES + 12) {
            cur.subject = format!("Revision {i}");
            history.record_at(&cur, t0 + Duration::from_secs(i as u64 + 1));
        }
        let mut undone = 0;
        while let Some(prev) = history.undo(&cur) {
            cur = prev;
            undone += 1;
        }
        assert_eq!(undone, MAX_UNDO_STATES);
    }
}
