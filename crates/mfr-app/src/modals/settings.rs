//! Persistent Settings Modal (`Cmd/Ctrl+,` or Settings gear button).
//!
//! Three clean tabs:
//! 1. **Defaults & Header**: default letterhead mode/lines/seal, default date format,
//!    auto margins, auto-fit font, 2-page numbering, and Dark/Light theme toggle.
//! 2. **Signature Blocks / People**: view, add, edit, delete cached [`PersonRecord`]s,
//!    Set Default Author, Import from CAC, and Export/Import Personnel JSON.
//! 3. **MCP & Files**: `mfr-mcp` binary path, one-click Copy MCP Config, and native
//!    `.mfr` file format / shortcut reference.

use std::path::PathBuf;

use chrono::Utc;
use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    SharedString, Subscription, Window, div, img, prelude::*, px, rgba,
};
use mfr_core::{
    Branch, DateFormat, LetterheadMode, MFR_FILE_SCHEMA_VERSION, PersonRecord, Rank,
};
use mfr_sign::{default_provider, parse_dod_cn};
use mfr_store::AppSettings;
use uuid::Uuid;

use crate::mfr_file::{
    MFR_EXTENSION, MFR_UTI, default_mfr_directory, display_short_path,
};
use crate::modals::palette::{build_mcp_config_json, resolve_mcp_binary_path};
use crate::modals::people::rank_and_filter_people;
use crate::text_input::{InputColors, TextInput, TextInputEvent};
use crate::theme::{Theme, format_shortcut, render_footer_hint, render_keycap};

/// Selectable branches for the inline Person Add/Edit form.
const SELECTABLE_BRANCHES: &[Branch] = &[
    Branch::USAF,
    Branch::USSF,
    Branch::USAFR,
    Branch::ANG,
    Branch::DAF,
    Branch::USA,
    Branch::USN,
    Branch::USMC,
    Branch::USCG,
];

/// Which letterhead seal a Settings control edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SealSlot {
    /// Upper-left DAF seal (packaged default, replaceable).
    Daf,
    /// Optional upper-right unit seal.
    Unit,
}

fn file_name_of(path: &str) -> SharedString {
    if let Some(label) = mfr_core::builtin_seal_label(path) {
        return label.into();
    }
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .into()
}

/// Active tab inside [`SettingsModal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    DefaultsHeader,
    People,
    McpFiles,
}

impl SettingsTab {
    pub const ALL: [Self; 3] = [Self::DefaultsHeader, Self::People, Self::McpFiles];

    pub fn label(self) -> &'static str {
        match self {
            Self::DefaultsHeader => "Defaults & Header",
            Self::People => "Signature Blocks",
            Self::McpFiles if crate::platform::IS_WEB => "Files",
            Self::McpFiles => "MCP & Files",
        }
    }
}

/// Events emitted by [`SettingsModal`] back to [`crate::workspace::WorkspaceView`].
#[derive(Debug, Clone)]
pub enum SettingsModalEvent {
    Close,
    /// Persistent settings changed; workspace should save to `LocalStore` and update theme.
    SettingsChanged(AppSettings),
    /// User clicked "Apply to Current Document".
    ApplyDefaultsToCurrentDocument(AppSettings),
    /// Personnel CRUD forwarded to `LocalStore`.
    SavePerson(Box<PersonRecord>),
    DeletePerson(Uuid),
    SetDefaultAuthor(Uuid),
    ImportPersonnelJson(String),
    /// Re-run the first-run setup wizard.
    RunSetupWizard,
    /// Settings -> Updates -> "Check for Updates".
    CheckForUpdates,
    /// Quick file actions from the MCP & Files tab.
    SaveMfrFile,
    SaveMfrFileAs,
    OpenMfrFile,
}

#[derive(Debug, Clone)]
enum StatusBanner {
    Info(String),
    Success(String),
    Error(String),
}

struct PersonForm {
    editing_id: Option<Uuid>,
    first_name: Entity<TextInput>,
    middle_initial: Entity<TextInput>,
    last_name: Entity<TextInput>,
    rank: Entity<TextInput>,
    duty_title: Entity<TextInput>,
    org_symbol: Entity<TextInput>,
    org_name: Entity<TextInput>,
    dsn_phone: Entity<TextInput>,
    email: Entity<TextInput>,
    branch_idx: usize,
    is_default_author: bool,
    use_count: u32,
    last_used_at: Option<chrono::DateTime<Utc>>,
}

impl PersonForm {
    fn from_record(record: Option<&PersonRecord>, cx: &mut Context<SettingsModal>) -> Self {
        let initial_rank = record
            .map(PersonRecord::rank_abbreviation)
            .unwrap_or_default();
        let branch_idx = record
            .and_then(|r| SELECTABLE_BRANCHES.iter().position(|x| x == &r.branch))
            .unwrap_or(0);

        let mk = |initial: &str, placeholder: &'static str, cx: &mut Context<SettingsModal>| {
            let val = initial.to_string();
            cx.new(move |cx| TextInput::new(val, cx).placeholder(placeholder))
        };

        Self {
            editing_id: record.map(|r| r.id),
            first_name: mk(
                record.map_or("", |r| r.first_name.as_str()),
                "First name",
                cx,
            ),
            middle_initial: mk(
                record.and_then(|r| r.middle_initial.as_deref()).unwrap_or(""),
                "MI",
                cx,
            ),
            last_name: mk(
                record.map_or("", |r| r.last_name.as_str()),
                "Last name",
                cx,
            ),
            rank: mk(
                &initial_rank,
                "Rank (e.g., Capt, Lt Col, MSgt, GS-13)",
                cx,
            ),
            duty_title: mk(
                record.map_or("", |r| r.duty_title.as_str()),
                "Duty title (e.g., Director of Operations)",
                cx,
            ),
            org_symbol: mk(
                record.map_or("", |r| r.org_symbol.as_str()),
                "Org/Symbol (e.g., 79 FS/DO)",
                cx,
            ),
            org_name: mk(
                record.and_then(|r| r.org_name.as_deref()).unwrap_or(""),
                "Organization name (optional)",
                cx,
            ),
            dsn_phone: mk(
                record.and_then(|r| r.dsn_phone.as_deref()).unwrap_or(""),
                "DSN phone (e.g., 493-5555)",
                cx,
            ),
            email: mk(
                record.and_then(|r| r.email.as_deref()).unwrap_or(""),
                "Email (e.g., jane.doe@us.af.mil)",
                cx,
            ),
            branch_idx,
            is_default_author: record.is_some_and(|r| r.is_default_author),
            use_count: record.map_or(0, |r| r.use_count),
            last_used_at: record.and_then(|r| r.last_used_at),
        }
    }

    fn build_record(&self, cx: &gpui::App) -> Result<PersonRecord, String> {
        let first = self.first_name.read(cx).text().trim().to_string();
        let last = self.last_name.read(cx).text().trim().to_string();
        if first.is_empty() || last.is_empty() {
            return Err("First name and last name are required.".into());
        }
        let opt = |input: &Entity<TextInput>| -> Option<String> {
            let v = input.read(cx).text().trim().to_string();
            (!v.is_empty()).then_some(v)
        };
        let rank_raw = self.rank.read(cx).text().trim().to_string();
        let (rank, custom_rank) = if rank_raw.is_empty() {
            (Rank::Civilian, None)
        } else if let Some(parsed) = Rank::parse(&rank_raw) {
            (parsed, None)
        } else {
            (Rank::Civilian, Some(rank_raw))
        };
        Ok(PersonRecord {
            id: self.editing_id.unwrap_or_else(Uuid::new_v4),
            first_name: first,
            middle_initial: opt(&self.middle_initial),
            last_name: last,
            suffix: None,
            rank,
            custom_rank,
            branch: SELECTABLE_BRANCHES
                .get(self.branch_idx)
                .cloned()
                .unwrap_or(Branch::USAF),
            credentials: None,
            duty_title: self.duty_title.read(cx).text().trim().to_string(),
            org_symbol: self.org_symbol.read(cx).text().trim().to_string(),
            org_name: opt(&self.org_name),
            street_address: None,
            city_state_zip: None,
            dsn_phone: opt(&self.dsn_phone),
            comm_phone: None,
            email: opt(&self.email),
            is_default_author: self.is_default_author,
            use_count: self.use_count,
            last_used_at: self.last_used_at,
        })
    }

    fn sync_colors(&self, colors: InputColors, cx: &mut Context<SettingsModal>) {
        for input in [
            &self.first_name,
            &self.middle_initial,
            &self.last_name,
            &self.rank,
            &self.duty_title,
            &self.org_symbol,
            &self.org_name,
            &self.dsn_phone,
            &self.email,
        ] {
            input.update(cx, |inp, cx| inp.set_colors(colors, cx));
        }
    }
}

pub struct SettingsModal {
    theme: Theme,
    tab: SettingsTab,
    settings: AppSettings,
    people: Vec<PersonRecord>,
    active_file_path: Option<PathBuf>,
    department_input: Entity<TextInput>,
    organization_input: Entity<TextInput>,
    _input_subs: Vec<Subscription>,
    person_form: Option<PersonForm>,
    cac_busy: bool,
    status: Option<StatusBanner>,
    focus_handle: FocusHandle,
}

impl EventEmitter<SettingsModalEvent> for SettingsModal {}

impl Focusable for SettingsModal {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SettingsModal {
    pub fn new(
        theme: Theme,
        settings: AppSettings,
        people: Vec<PersonRecord>,
        active_file_path: Option<PathBuf>,
        initial_tab: SettingsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let dept_val = settings.department_line.clone();
        let org_val = settings.organization_line.clone();

        let department_input = cx.new(|cx| {
            TextInput::new(dept_val, cx).placeholder("DEPARTMENT OF THE AIR FORCE")
        });
        let organization_input = cx.new(|cx| {
            TextInput::new(org_val, cx).placeholder("APPROVED ORGANIZATIONAL LETTERHEAD")
        });

        let sub_dept = cx.subscribe_in(
            &department_input,
            window,
            |this, input, event: &TextInputEvent, _, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    this.settings.department_line = input.read(cx).text().to_string();
                    this.emit_settings_changed(cx);
                }
            },
        );
        let sub_org = cx.subscribe_in(
            &organization_input,
            window,
            |this, input, event: &TextInputEvent, _, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    this.settings.organization_line = input.read(cx).text().to_string();
                    this.emit_settings_changed(cx);
                }
            },
        );

        let modal = Self {
            theme,
            tab: initial_tab,
            settings,
            people,
            active_file_path,
            department_input,
            organization_input,
            _input_subs: vec![sub_dept, sub_org],
            person_form: None,
            cac_busy: false,
            status: None,
            focus_handle: cx.focus_handle(),
        };
        modal.sync_input_colors(cx);
        modal
    }

    pub fn sync_state(
        &mut self,
        theme: Theme,
        settings: AppSettings,
        people: Vec<PersonRecord>,
        active_file_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.theme = theme;
        self.settings = settings;
        self.people = people;
        self.active_file_path = active_file_path;
        let dept = self.settings.department_line.clone();
        let org = self.settings.organization_line.clone();
        self.department_input
            .update(cx, |inp, cx| inp.set_text(dept, cx));
        self.organization_input
            .update(cx, |inp, cx| inp.set_text(org, cx));
        self.sync_input_colors(cx);
        cx.notify();
    }

    fn sync_input_colors(&self, cx: &mut Context<Self>) {
        let colors = InputColors {
            placeholder: self.theme.text_muted.opacity(0.65),
            cursor: self.theme.accent,
            selection: self.theme.accent.opacity(0.28),
        };
        self.department_input
            .update(cx, |inp, cx| inp.set_colors(colors, cx));
        self.organization_input
            .update(cx, |inp, cx| inp.set_colors(colors, cx));
        if let Some(form) = &self.person_form {
            form.sync_colors(colors, cx);
        }
    }

    fn emit_settings_changed(&mut self, cx: &mut Context<Self>) {
        self.theme = if self.settings.dark_mode {
            Theme::dark()
        } else {
            Theme::light()
        };
        self.sync_input_colors(cx);
        cx.emit(SettingsModalEvent::SettingsChanged(self.settings.clone()));
        cx.notify();
    }

    fn reset_defaults(&mut self, cx: &mut Context<Self>) {
        // Restoring formatting defaults is not a reason to re-run first-time setup.
        self.settings = AppSettings {
            setup_status: self.settings.setup_status,
            ..AppSettings::default()
        };
        let dept = self.settings.department_line.clone();
        let org = self.settings.organization_line.clone();
        self.department_input
            .update(cx, |inp, cx| inp.set_text(dept, cx));
        self.organization_input
            .update(cx, |inp, cx| inp.set_text(org, cx));
        self.status = Some(StatusBanner::Success("Restored default settings.".into()));
        self.emit_settings_changed(cx);
    }

    fn open_person_form(&mut self, record: Option<&PersonRecord>, cx: &mut Context<Self>) {
        let form = PersonForm::from_record(record, cx);
        let colors = InputColors {
            placeholder: self.theme.text_muted.opacity(0.65),
            cursor: self.theme.accent,
            selection: self.theme.accent.opacity(0.28),
        };
        form.sync_colors(colors, cx);
        self.person_form = Some(form);
        self.status = None;
        cx.notify();
    }

    fn save_person_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.person_form else {
            return;
        };
        match form.build_record(cx) {
            Ok(person) => {
                self.person_form = None;
                self.status = Some(StatusBanner::Success(format!(
                    "Saved {} {}.",
                    person.rank_abbreviation(),
                    person.last_name
                )));
                cx.emit(SettingsModalEvent::SavePerson(Box::new(person)));
                cx.notify();
            }
            Err(msg) => {
                self.status = Some(StatusBanner::Error(msg));
                cx.notify();
            }
        }
    }

    fn import_from_cac(&mut self, cx: &mut Context<Self>) {
        if self.cac_busy {
            return;
        }
        self.cac_busy = true;
        self.status = Some(StatusBanner::Info(
            "Reading DoD smart card / CAC certificates…".into(),
        ));
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            let provider = default_provider();
            provider.list_signing_certificates()
        });

        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.cac_busy = false;
                match result {
                    Ok(certs) if certs.is_empty() => {
                        this.status = Some(StatusBanner::Error(
                            "No valid CAC digital signature certificate detected.".into(),
                        ));
                    }
                    Ok(certs) => {
                        let cert = &certs[0];
                        let parsed = parse_dod_cn(&cert.subject_cn);
                        let (first, mi, last) = match parsed {
                            Some(info) => (info.first_name, info.middle_initial, info.last_name),
                            None => (String::new(), None, cert.subject_cn.clone()),
                        };
                        let draft = PersonRecord {
                            id: Uuid::new_v4(),
                            first_name: first,
                            middle_initial: mi,
                            last_name: last,
                            suffix: None,
                            rank: Rank::Capt,
                            custom_rank: None,
                            branch: Branch::USAF,
                            credentials: None,
                            duty_title: String::new(),
                            org_symbol: String::new(),
                            org_name: None,
                            street_address: None,
                            city_state_zip: None,
                            dsn_phone: None,
                            comm_phone: None,
                            email: cert.email.clone(),
                            is_default_author: this.people.is_empty(),
                            use_count: 0,
                            last_used_at: None,
                        };
                        this.open_person_form(Some(&draft), cx);
                        if let Some(form) = &mut this.person_form {
                            // New record (not editing an existing stored person).
                            form.editing_id = None;
                        }
                        this.status = Some(StatusBanner::Success(format!(
                            "Loaded identity from CAC ({}). Review and click Save.",
                            cert.subject_cn
                        )));
                    }
                    Err(err) => {
                        this.status = Some(StatusBanner::Error(format!(
                            "CAC discovery failed: {err}"
                        )));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn export_personnel_json(&mut self, cx: &mut Context<Self>) {
        let mut sorted = self.people.clone();
        sorted.sort_by_key(|p| {
            (
                p.last_name.to_lowercase(),
                p.first_name.to_lowercase(),
                p.id,
            )
        });
        let json = match serde_json::to_string_pretty(&sorted) {
            Ok(j) => j,
            Err(e) => {
                self.status = Some(StatusBanner::Error(format!(
                    "Could not serialize personnel JSON: {e}"
                )));
                cx.notify();
                return;
            }
        };
        let dir = default_mfr_directory(self.active_file_path.as_deref());
        let saving = crate::platform::save_file(cx, &dir, "mfr-personnel.json", "json", json.into_bytes());
        cx.spawn(async move |this, cx| {
            let outcome = match saving.await {
                Ok(Some(location)) => Ok(format!("Exported personnel to {location}")),
                Ok(None) => return,
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| {
                this.status = Some(match outcome {
                    Ok(msg) => StatusBanner::Success(msg),
                    Err(msg) => StatusBanner::Error(msg),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Lets the user pick a PNG/JPEG, copies it into the app data `seals/` folder (so it survives
    /// the original moving), and stores it as the default for new documents — either replacing
    /// the left DAF seal or as the optional right-hand unit seal.
    fn upload_seal(&mut self, slot: SealSlot, cx: &mut Context<Self>) {
        let prompt = match slot {
            SealSlot::Daf => "Select DAF Seal Replacement (.png, .jpg, .jpeg)",
            SealSlot::Unit => "Select Unit Seal (.png, .jpg, .jpeg)",
        };
        let picker = crate::platform::pick_file(cx, prompt, ".png,.jpg,.jpeg");
        cx.spawn(async move |this, cx| {
            let file = match picker.await {
                Ok(Some(file)) => file,
                Ok(None) => return,
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.status = Some(StatusBanner::Error(e));
                        cx.notify();
                    });
                    return;
                }
            };
            let imported = crate::platform::import_seal(&file);
            let _ = this.update(cx, |this, cx| {
                match imported {
                    Ok(stored) => {
                        let stored = Some(stored);
                        match slot {
                            SealSlot::Daf => this.settings.default_custom_seal_path = stored,
                            SealSlot::Unit => this.settings.default_unit_seal_path = stored,
                        }
                        this.status = Some(StatusBanner::Success(
                            "Seal saved as the default for new documents. Use \"Apply to Current Doc\" to update this one."
                                .into(),
                        ));
                        this.emit_settings_changed(cx);
                    }
                    Err(e) => {
                        this.status = Some(StatusBanner::Error(format!(
                            "Could not use {} as a seal (PNG or JPEG up to 8 MB required): {e}",
                            file.name
                        )));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Reset to DAF Seal" (left) / "Remove Unit Seal" (right).
    fn clear_seal(&mut self, slot: SealSlot, cx: &mut Context<Self>) {
        let msg = match slot {
            SealSlot::Daf => {
                self.settings.default_custom_seal_path = None;
                "Restored the default Department of the Air Force seal."
            }
            SealSlot::Unit => {
                self.settings.default_unit_seal_path = None;
                "Removed the unit seal from the default letterhead."
            }
        };
        self.status = Some(StatusBanner::Success(msg.into()));
        self.emit_settings_changed(cx);
    }

    fn import_personnel_json(&mut self, cx: &mut Context<Self>) {
        let picker = crate::platform::pick_file(cx, "Select Personnel JSON", ".json");
        cx.spawn(async move |this, cx| {
            let read_res = match picker.await {
                Ok(Some(file)) => {
                    String::from_utf8(file.bytes).map_err(|_| format!("{} is not a text file.", file.name))
                }
                Ok(None) => return,
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| match read_res {
                Ok(json) => {
                    // Validate JSON syntax before forwarding to workspace/store.
                    match serde_json::from_str::<Vec<PersonRecord>>(&json) {
                        Ok(list) => {
                            let count = list.len();
                            this.status = Some(StatusBanner::Success(format!(
                                "Imported {count} personnel record(s)."
                            )));
                            cx.emit(SettingsModalEvent::ImportPersonnelJson(json));
                        }
                        Err(e) => {
                            this.status = Some(StatusBanner::Error(format!(
                                "Invalid personnel JSON: {e}"
                            )));
                        }
                    }
                    cx.notify();
                }
                Err(msg) => {
                    this.status = Some(StatusBanner::Error(msg));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn copy_mcp_config(&mut self, cx: &mut Context<Self>) {
        let binary_path = resolve_mcp_binary_path();
        let json = build_mcp_config_json(&binary_path);
        cx.write_to_clipboard(ClipboardItem::new_string(json));
        self.status = Some(StatusBanner::Success(
            "Copied MCP server config JSON to clipboard.".into(),
        ));
        cx.notify();
    }

    fn render_defaults_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let s = &self.settings;

        div()
            .flex()
            .flex_col()
            .gap_4()
            // Section 1: Default Letterhead / Header
            .child(
                section_card(t, "Default Letterhead & Header", "Applied automatically to new documents.")
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(field_label("Letterhead Mode", t))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .children([
                                        (LetterheadMode::ComputerGenerated, "Computer-Generated"),
                                        (LetterheadMode::PrePrintedReserve, "Pre-Printed Reserve"),
                                        (LetterheadMode::PlainBond, "Plain Bond"),
                                    ].into_iter().enumerate().map(|(idx, (mode, label))| {
                                        let active = s.letterhead_mode == mode;
                                        let mode_clone = mode.clone();
                                        choice_pill(
                                            SharedString::from(format!("settings-lh-mode-{idx}")),
                                            label,
                                            active,
                                            t,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.settings.letterhead_mode = mode_clone.clone();
                                            this.emit_settings_changed(cx);
                                        }))
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Department Line (Line 1, 12pt Copperplate)", t))
                            .child(input_box(t).child(self.department_input.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Organization Line (Line 2, 10.5pt Copperplate)", t))
                            .child(input_box(t).child(self.organization_input.clone())),
                    )
                    .child(
                        toggle_row(
                            "settings-show-seal",
                            "Show USAF / DoD Seal on Letterhead",
                            "Displays the organizational seal at upper left on Page 1.",
                            s.show_seal,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.show_seal = !this.settings.show_seal;
                            this.emit_settings_changed(cx);
                        })),
                    )
                    .child(self.render_seal_control(SealSlot::Daf, cx))
                    .child(self.render_seal_control(SealSlot::Unit, cx)),
            )
            // Section 2: Formatting & Pagination Defaults
            .child(
                section_card(t, "AFH 33-337 Formatting Defaults", "Used when instantiating templates and blank MFRs.")
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(field_label("Default Date Format", t))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .children([
                                        (DateFormat::MilitaryLong, "15 October 2026 (Military Long)"),
                                        (DateFormat::MilitaryShort, "15 Oct 26 (Military Short)"),
                                        (DateFormat::Civilian, "October 15, 2026 (Civilian)"),
                                    ].into_iter().enumerate().map(|(idx, (fmt, label))| {
                                        let active = s.date_format == fmt;
                                        choice_pill(
                                            SharedString::from(format!("settings-date-fmt-{idx}")),
                                            label,
                                            active,
                                            t,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.settings.date_format = fmt;
                                            this.emit_settings_changed(cx);
                                        }))
                                    })),
                            ),
                    )
                    .child(
                        toggle_row(
                            "settings-auto-margins",
                            "Auto Dynamic Margins",
                            "Automatically adjusts margins by line count (1.0\" / 1.25\" / 1.5\") per AFH 33-337 p. 163.",
                            s.auto_margins,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.auto_margins = !this.settings.auto_margins;
                            this.emit_settings_changed(cx);
                        })),
                    )
                    .child(
                        toggle_row(
                            "settings-auto-fit",
                            "Auto-Fit Font Scaling (12pt → 11pt → 10pt)",
                            "Prevents orphan signature blocks on continuation pages by scaling uniformly down to 10pt.",
                            s.auto_fit_font,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.auto_fit_font = !this.settings.auto_fit_font;
                            this.emit_settings_changed(cx);
                        })),
                    )
                    .child(
                        toggle_row(
                            "settings-two-page-nums",
                            "Show Page Numbers on 2-Page Memos",
                            "Page 1 is never numbered; 3+ page memos are always numbered.",
                            s.show_page_numbers_on_two_page,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.show_page_numbers_on_two_page =
                                !this.settings.show_page_numbers_on_two_page;
                            this.emit_settings_changed(cx);
                        })),
                    ),
            )
            // Section 3: Appearance & Actions
            .child(
                section_card(t, "Appearance", "Saved immediately and restored on launch.")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        choice_pill("settings-theme-dark".into(), "Dark Theme", s.dark_mode, t)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if !this.settings.dark_mode {
                                                    this.settings.dark_mode = true;
                                                    this.emit_settings_changed(cx);
                                                }
                                            })),
                                    )
                                    .child(
                                        choice_pill("settings-theme-light".into(), "Light Theme", !s.dark_mode, t)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if this.settings.dark_mode {
                                                    this.settings.dark_mode = false;
                                                    this.emit_settings_changed(cx);
                                                }
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        secondary_button("settings-apply-current", "Apply to Current Doc", t)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.status = Some(StatusBanner::Success(
                                                    "Applied default letterhead & formatting to current document.".into(),
                                                ));
                                                cx.emit(SettingsModalEvent::ApplyDefaultsToCurrentDocument(
                                                    this.settings.clone(),
                                                ));
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        secondary_button("settings-run-setup", "Run Setup Wizard…", t)
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.emit(SettingsModalEvent::RunSetupWizard);
                                            })),
                                    )
                                    .child(
                                        secondary_button("settings-reset-defaults", "Reset Defaults", t)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.reset_defaults(cx);
                                            })),
                                    ),
                            ),
                    ),
            )
            .when(!crate::platform::IS_WEB, |el| el.child(self.render_updates_section(cx)))
    }

    /// Settings -> Updates (desktop only): automatic update checks + "Check Now".
    fn render_updates_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let version = env!("CARGO_PKG_VERSION");
        #[cfg(not(target_family = "wasm"))]
        let supported = crate::updater::supported();
        #[cfg(target_family = "wasm")]
        let supported = false;
        let subtitle = if supported {
            "MFR Studio checks GitHub for new versions every few hours."
        } else {
            "Development build: only release builds from GitHub update themselves."
        };
        section_card(t, "Updates", subtitle)
            .when(supported, |el| {
                el.child(
                    toggle_row(
                        "settings-auto-update",
                        "Install Updates Automatically",
                        "Downloads signed releases in the background; they take effect after a restart.",
                        self.settings.auto_update,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings.auto_update = !this.settings.auto_update;
                        this.emit_settings_changed(cx);
                    })),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_muted)
                            .child(format!("MFR Studio {version}")),
                    )
                    .when(supported, |el| {
                        el.child(
                            secondary_button("settings-check-updates", "Check for Updates", t)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(SettingsModalEvent::CheckForUpdates);
                                })),
                        )
                    }),
            )
    }

    /// Seal control row: thumbnail of the active seal, its label, Upload / Reset buttons.
    ///
    /// Left slot = DAF seal (packaged default, replaceable); right slot = optional unit seal.
    fn render_seal_control(&self, slot: SealSlot, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let (path, label, id) = match slot {
            SealSlot::Daf => (
                self.settings.default_custom_seal_path.as_deref(),
                "Seal — Upper Left (DAF)",
                "daf",
            ),
            SealSlot::Unit => (
                self.settings.default_unit_seal_path.as_deref(),
                "Unit Seal — Upper Right (optional)",
                "unit",
            ),
        };
        let loads = crate::seal::custom_seal_loads(path);
        let (title, detail): (SharedString, SharedString) = match (slot, path, loads) {
            (SealSlot::Daf, Some(p), true) => ("Custom Seal".into(), file_name_of(p)),
            (SealSlot::Daf, Some(_), false) => (
                "Default DAF Seal".into(),
                "Saved replacement file is missing — using the DAF seal.".into(),
            ),
            (SealSlot::Daf, None, _) => (
                "Default DAF Seal".into(),
                "Seal of the Department of the Air Force (packaged).".into(),
            ),
            (SealSlot::Unit, Some(p), true) => ("Unit Seal".into(), file_name_of(p)),
            (SealSlot::Unit, Some(_), false) => (
                "No Unit Seal".into(),
                "Saved unit seal file is missing — nothing is drawn.".into(),
            ),
            (SealSlot::Unit, None, _) => (
                "No Unit Seal".into(),
                "Upload a PNG or JPEG to show your unit's seal on the right.".into(),
            ),
        };
        let thumb = match slot {
            SealSlot::Daf => Some(crate::seal::seal_image(path)),
            SealSlot::Unit => crate::seal::load_cached(path),
        };
        let (upload_label, clear_label) = match slot {
            SealSlot::Daf => ("Replace DAF Seal…", "Reset to DAF Seal"),
            SealSlot::Unit => ("Upload Unit Seal…", "Remove Unit Seal"),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(field_label(label, t))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        // Seals are black ink on transparency: always preview on white paper.
                        div()
                            .id(SharedString::from(format!("settings-seal-preview-{id}")))
                            .flex_none()
                            .size(px(64.0))
                            .p(px(3.0))
                            .rounded(px(6.0))
                            .bg(t.paper_bg)
                            .border_1()
                            .border_color(t.border)
                            .children(thumb.map(|image| img(image).size_full())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .child(title),
                            )
                            .child(div().text_xs().text_color(t.text_muted).child(detail))
                            .child(
                                div()
                                    .mt_1()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        secondary_button(
                                            SharedString::from(format!("settings-seal-upload-{id}")),
                                            upload_label,
                                            t,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.upload_seal(slot, cx);
                                        })),
                                    )
                                    .child(
                                        secondary_button(
                                            SharedString::from(format!("settings-seal-clear-{id}")),
                                            clear_label,
                                            t,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.clear_seal(slot, cx);
                                        })),
                                    ),
                            ),
                    ),
            )
    }

    fn render_people_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let ranked = rank_and_filter_people(&self.people, "", Utc::now());

        div()
            .flex()
            .flex_col()
            .gap_3()
            // Action bar
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                primary_button("settings-add-person", "+ Add Person", t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_person_form(None, cx);
                                    })),
                            )
                            .when(!crate::platform::IS_WEB, |el| el.child(
                                secondary_button(
                                    "settings-import-cac",
                                    if self.cac_busy {
                                        "Reading CAC…"
                                    } else {
                                        "Import from CAC"
                                    },
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.import_from_cac(cx);
                                })),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                secondary_button("settings-export-people-json", "Export JSON", t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_personnel_json(cx);
                                    })),
                            )
                            .child(
                                secondary_button("settings-import-people-json", "Import JSON", t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.import_personnel_json(cx);
                                    })),
                            ),
                    ),
            )
            // Optional inline Add/Edit form
            .when_some(self.person_form.as_ref(), |el, form| {
                let branch_label = format!(
                    "{:?}",
                    SELECTABLE_BRANCHES
                        .get(form.branch_idx)
                        .unwrap_or(&Branch::USAF)
                );
                let title = if form.editing_id.is_some() {
                    "Edit Cached Person"
                } else {
                    "Add Person to Signature Cache"
                };

                el.child(
                    section_card(t, title, "Used for 1-click signature blocks and default author pre-fill.")
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().child(input_box(t).child(form.first_name.clone())))
                                .child(div().w(px(64.0)).child(input_box(t).child(form.middle_initial.clone())))
                                .child(div().flex_1().child(input_box(t).child(form.last_name.clone()))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(210.0)).child(input_box(t).child(form.rank.clone())))
                                .child(
                                    secondary_button(
                                        "settings-form-branch",
                                        SharedString::from(format!("Branch: {branch_label} ▸")),
                                        t,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(f) = &mut this.person_form {
                                            f.branch_idx = (f.branch_idx + 1) % SELECTABLE_BRANCHES.len();
                                            cx.notify();
                                        }
                                    })),
                                )
                                .child(
                                    choice_pill(
                                        "settings-form-default".into(),
                                        if form.is_default_author {
                                            "★ Default Author"
                                        } else {
                                            "Set as Default Author"
                                        },
                                        form.is_default_author,
                                        t,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(f) = &mut this.person_form {
                                            f.is_default_author = !f.is_default_author;
                                            cx.notify();
                                        }
                                    })),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().child(input_box(t).child(form.duty_title.clone())))
                                .child(div().w(px(160.0)).child(input_box(t).child(form.org_symbol.clone()))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().child(input_box(t).child(form.org_name.clone())))
                                .child(div().w(px(130.0)).child(input_box(t).child(form.dsn_phone.clone())))
                                .child(div().flex_1().child(input_box(t).child(form.email.clone()))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_2()
                                .child(
                                    secondary_button("settings-form-cancel", "Cancel", t)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.person_form = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    primary_button("settings-form-save", "Save Person", t)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.save_person_form(cx);
                                        })),
                                ),
                        ),
                )
            })
            // Cached Personnel list
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(ranked.is_empty(), |el| {
                        el.child(
                            div()
                                .p_4()
                                .rounded(px(6.0))
                                .bg(t.bg_panel)
                                .border_1()
                                .border_color(t.border)
                                .text_xs()
                                .text_color(t.text_muted)
                                .child("No cached personnel yet. Click \"+ Add Person\" or \"Import from CAC\"."),
                        )
                    })
                    .children(ranked.into_iter().map(|person| {
                        let id = person.id;
                        let person_for_edit = person.clone();
                        let heading = format!(
                            "{}, {}, {}",
                            person.uppercase_full_name(),
                            person.rank_signature_display(),
                            person.branch.as_str()
                        );
                        let sub_parts: Vec<String> = [
                            (!person.duty_title.is_empty()).then(|| person.duty_title.clone()),
                            (!person.org_symbol.is_empty()).then(|| person.org_symbol.clone()),
                            person.email.clone(),
                        ]
                        .into_iter()
                        .flatten()
                        .collect();
                        let subtitle = sub_parts.join(" · ");

                        div()
                            .id(SharedString::from(format!("settings-person-row-{id}")))
                            .px_3()
                            .py_2()
                            .rounded(px(6.0))
                            .bg(t.bg_panel)
                            .border_1()
                            .border_color(if person.is_default_author {
                                t.accent.opacity(0.45)
                            } else {
                                t.border
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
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
                                                    .truncate()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.text_primary)
                                                    .child(heading),
                                            )
                                            .when(person.is_default_author, |el| {
                                                el.child(
                                                    div()
                                                        .flex_none()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(t.accent.opacity(0.15))
                                                        .text_xs()
                                                        .text_color(t.accent)
                                                        .child("Default Author"),
                                                )
                                            }),
                                    )
                                    .when(!subtitle.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .truncate()
                                                .text_xs()
                                                .text_color(t.text_muted)
                                                .child(subtitle),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .when(!person.is_default_author, |el| {
                                        el.child(
                                            secondary_button(
                                                SharedString::from(format!("settings-set-def-{id}")),
                                                "Set Default",
                                                t,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.status = Some(StatusBanner::Success(
                                                    "Updated default author.".into(),
                                                ));
                                                cx.emit(SettingsModalEvent::SetDefaultAuthor(id));
                                                cx.notify();
                                            })),
                                        )
                                    })
                                    .child(
                                        secondary_button(
                                            SharedString::from(format!("settings-edit-person-{id}")),
                                            "Edit",
                                            t,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_person_form(Some(&person_for_edit), cx);
                                        })),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("settings-del-person-{id}")))
                                            .h(px(24.0))
                                            .px_2()
                                            .flex()
                                            .items_center()
                                            .rounded(px(5.0))
                                            .border_1()
                                            .border_color(t.border)
                                            .text_xs()
                                            .text_color(t.text_muted)
                                            .hover(move |s| s.border_color(t.error).text_color(t.error))
                                            .cursor_pointer()
                                            .child("Delete")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.status = Some(StatusBanner::Info(
                                                    "Removed person from cache.".into(),
                                                ));
                                                cx.emit(SettingsModalEvent::DeletePerson(id));
                                                cx.notify();
                                            })),
                                    ),
                            )
                    })),
            )
    }

    fn render_mcp_files_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let mcp_path = resolve_mcp_binary_path();
        let mcp_display = display_short_path(std::path::Path::new(&mcp_path));
        let bound_display = self
            .active_file_path
            .as_deref()
            .map(display_short_path)
            .unwrap_or_else(|| "Not yet saved to a .mfr file (stored in local library)".into());

        div()
            .flex()
            .flex_col()
            .gap_4()
            // MCP Server Card (desktop only)
            .when(!crate::platform::IS_WEB, |el| el.child(
                section_card(
                    t,
                    "Model Context Protocol (MCP) Server",
                    "Connect T3 Code, Claude Desktop, Cursor, or CLI agents to author AFH 33-337 MFRs with live sync.",
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(field_label("Detected mfr-mcp Binary Path", t))
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded(px(6.0))
                                .bg(t.bg_input)
                                .border_1()
                                .border_color(t.border)
                                .text_xs()
                                .text_color(t.text_primary)
                                .child(mcp_display),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.text_muted)
                                .child("Transport: stdio JSON-RPC 2.0 · Shared SQLite WAL live sync"),
                        )
                        .child(
                            primary_button("settings-copy-mcp", "Copy MCP Config", t)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.copy_mcp_config(cx);
                                })),
                        ),
                ),
            ))
            // Native .mfr Files Card
            .child(
                section_card(
                    t,
                    "Native .mfr Document Files",
                    if crate::platform::IS_WEB {
                        "Portable, versioned JSON project files. Save As downloads one; Open .mfr loads one. Your library is kept in this browser."
                    } else {
                        "Portable, versioned JSON project files that open via Finder double-click or CLI."
                    },
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_xs()
                        .text_color(t.text_muted)
                        .child(format!(
                            "Format: .{MFR_EXTENSION} (and .mfr.json) · MfrFileEnvelope schema v{MFR_FILE_SCHEMA_VERSION}"
                        ))
                        .when(!crate::platform::IS_WEB, |el| el.child(format!("macOS UTI: {MFR_UTI}")))
                        .child(format!("Current document file: {bound_display}")),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            secondary_button(
                                "settings-save-mfr",
                                format!("Save .mfr ({})", format_shortcut("Cmd/Ctrl+S")),
                                t,
                            )
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(SettingsModalEvent::SaveMfrFile);
                            })),
                        )
                        .child(
                            secondary_button(
                                "settings-save-as-mfr",
                                format!("Save As .mfr… ({})", format_shortcut("Cmd/Ctrl+Shift+S")),
                                t,
                            )
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(SettingsModalEvent::SaveMfrFileAs);
                            })),
                        )
                        .child(
                            secondary_button(
                                "settings-open-mfr",
                                format!("Open .mfr… ({})", format_shortcut("Cmd/Ctrl+O")),
                                t,
                            )
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(SettingsModalEvent::OpenMfrFile);
                            })),
                        ),
                ),
            )
    }
}

impl Render for SettingsModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let active_tab = self.tab;

        div()
            .id("settings-backdrop")
            .absolute()
            .inset_0()
            .p(px(20.0))
            .bg(t.backdrop())
            .occlude()
            .flex()
            .justify_center()
            .items_center()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    if this.person_form.is_some() {
                        this.person_form = None;
                        cx.notify();
                    } else {
                        cx.emit(SettingsModalEvent::Close);
                    }
                }
            }))
            .on_click(cx.listener(|_, _, _, cx| {
                cx.emit(SettingsModalEvent::Close);
            }))
            .child(
                div()
                    .id("settings-dialog")
                    .w(px(720.0))
                    .max_w_full()
                    .h(px(580.0))
                    .max_h_full()
                    .bg(t.bg_elevated)
                    .border_1()
                    .border_color(t.border_strong())
                    .rounded(px(10.0))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    // Header + Tabs
                    .child(
                        div()
                            .px_5()
                            .pt_4()
                            .pb_3()
                            .border_b_1()
                            .border_color(t.border)
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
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
                                                    .text_sm()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.text_primary)
                                                    .child("Settings"),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(t.text_muted)
                                                    .child("Saved automatically"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("settings-close-btn")
                                            .px_2()
                                            .py(px(2.0))
                                            .rounded(px(5.0))
                                            .text_xs()
                                            .text_color(t.text_muted)
                                            .hover(move |s| {
                                                s.bg(t.bg_hover).text_color(t.text_primary)
                                            })
                                            .cursor_pointer()
                                            .child("✕")
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.emit(SettingsModalEvent::Close);
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .children(SettingsTab::ALL.into_iter().enumerate().map(
                                        |(idx, tab)| {
                                            let is_active = tab == active_tab;
                                            div()
                                                .id(SharedString::from(format!("settings-tab-{idx}")))
                                                .px_3()
                                                .py(px(5.0))
                                                .rounded(px(6.0))
                                                .text_xs()
                                                .font_weight(if is_active {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .bg(if is_active {
                                                    t.accent.opacity(0.14)
                                                } else {
                                                    rgba(0x00000000).into()
                                                })
                                                .text_color(if is_active {
                                                    t.accent
                                                } else {
                                                    t.text_muted
                                                })
                                                .hover(move |s| {
                                                    s.bg(t.bg_hover).text_color(t.text_primary)
                                                })
                                                .cursor_pointer()
                                                .child(tab.label())
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.tab = tab;
                                                    this.status = None;
                                                    cx.notify();
                                                }))
                                        },
                                    )),
                            ),
                    )
                    // Status banner (if any)
                    .when_some(self.status.as_ref(), |el, status| {
                        let (color, msg) = match status {
                            StatusBanner::Info(m) => (t.accent, m.clone()),
                            StatusBanner::Success(m) => (t.success, m.clone()),
                            StatusBanner::Error(m) => (t.error, m.clone()),
                        };
                        el.child(
                            div()
                                .px_5()
                                .py_2()
                                .bg(color.opacity(0.12))
                                .border_b_1()
                                .border_color(color.opacity(0.35))
                                .text_xs()
                                .text_color(color)
                                .child(msg),
                        )
                    })
                    // Scrollable tab content
                    .child(
                        div()
                            .id("settings-body-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_5()
                            .child(match active_tab {
                                SettingsTab::DefaultsHeader => {
                                    self.render_defaults_tab(cx).into_any_element()
                                }
                                SettingsTab::People => {
                                    self.render_people_tab(cx).into_any_element()
                                }
                                SettingsTab::McpFiles => {
                                    self.render_mcp_files_tab(cx).into_any_element()
                                }
                            }),
                    )
                    // Footer
                    .child(
                        div()
                            .px_5()
                            .py(px(8.0))
                            .bg(t.bg_panel)
                            .border_t_1()
                            .border_color(t.border_subtle())
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(render_footer_hint("Esc", "Close", t))
                            .child(render_keycap(format_shortcut("Cmd/Ctrl+,"), t)),
                    ),
            )
    }
}

// ---------------------------------------------------------------------------
// Minimalist UI helpers
// ---------------------------------------------------------------------------

pub(crate) fn section_card(t: Theme, title: &'static str, subtitle: &'static str) -> gpui::Div {
    div()
        .p_4()
        .rounded(px(8.0))
        .bg(t.bg_panel)
        .border_1()
        .border_color(t.border)
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .child(title),
                )
                .child(div().text_xs().text_color(t.text_muted).child(subtitle)),
        )
}

pub(crate) fn field_label(text: &'static str, t: Theme) -> gpui::Div {
    div()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text_muted)
        .child(text)
}

pub(crate) fn input_box(t: Theme) -> gpui::Div {
    div()
        .px_2()
        .py(px(5.0))
        .rounded(px(6.0))
        .bg(t.bg_input)
        .border_1()
        .border_color(t.border)
        .text_xs()
        .text_color(t.text_primary)
}

pub(crate) fn choice_pill(
    id: SharedString,
    label: impl Into<SharedString>,
    active: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(26.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(if active { t.accent } else { t.border })
        .bg(if active {
            t.accent.opacity(0.14)
        } else {
            t.bg_input
        })
        .text_xs()
        .text_color(if active { t.accent } else { t.text_primary })
        .hover(move |s| s.border_color(t.accent))
        .cursor_pointer()
        .child(label.into())
}

fn toggle_row(
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    checked: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_3()
        .py_2()
        .rounded(px(6.0))
        .bg(t.bg_input)
        .border_1()
        .border_color(t.border)
        .hover(move |s| s.border_color(t.accent.opacity(0.6)))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(div().text_xs().text_color(t.text_primary).child(title))
                .child(div().text_xs().text_color(t.text_muted).child(subtitle)),
        )
        .child(
            div()
                .flex_none()
                .w(px(34.0))
                .h(px(18.0))
                .px(px(2.0))
                .rounded_full()
                .bg(if checked { t.accent } else { t.border })
                .flex()
                .items_center()
                .when(checked, |el| el.justify_end())
                .when(!checked, |el| el.justify_start())
                .child(
                    div()
                        .size(px(14.0))
                        .rounded_full()
                        .bg(if checked { t.on_accent } else { t.text_muted }),
                ),
        )
}

pub(crate) fn primary_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(26.0))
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
        .child(label.into())
}

pub(crate) fn secondary_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(24.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .rounded(px(5.0))
        .bg(t.bg_input)
        .border_1()
        .border_color(t.border)
        .text_xs()
        .text_color(t.text_primary)
        .hover(move |s| s.bg(t.bg_hover))
        .cursor_pointer()
        .child(label.into())
}
