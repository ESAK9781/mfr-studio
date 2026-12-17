use std::rc::Rc;

use gpui::{Context, FontWeight, SharedString, Window, div, prelude::*, px};
use mfr_core::{DateFormat, DocumentKind, LetterheadMode, builtin_templates};
use mfr_lint::FixAction;

use crate::theme::{Theme, format_shortcut, render_footer_hint, render_keycap};

/// Executable action dispatched by the Command Palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    OpenMfrFile,
    SaveMfrFile,
    SaveMfrFileAs,
    OpenPeopleModal,
    RunSetupWizard,
    CheckForUpdates,
    UndoDocument,
    RedoDocument,
    OpenRecentLibrary,
    OpenTemplateGallery,
    SaveAsTemplate,
    LoadBuiltinTemplate(String),
    CopyMcpConfig,
    SetDocumentKind(DocumentKind),
    SetLetterheadMode(LetterheadMode),
    CycleLetterheadMode,
    ToggleSeal,
    ToggleAutoMargins,
    ToggleAutoFitFont,
    ToggleTwoPageNumbers,
    ToggleAuthorityLine,
    ToggleElectronicSignedStamp,
    SetDateFormat(DateFormat),
    ApplyFix(FixAction),
    FixAllSafe,
    ToggleDiagnosticsDrawer,
    ToggleSidebar,
    TogglePreview,
    ToggleFocusMode,
    ToggleTheme,
}

/// A single entry in the Command Palette catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteCommand {
    pub id: String,
    pub title: String,
    pub category: &'static str,
    pub shortcut: Option<&'static str>,
    pub keywords: String,
    pub action: PaletteAction,
}

/// Interactive state for the `Cmd/Ctrl+K` Command Palette.
#[derive(Debug, Default, Clone)]
pub struct PaletteState {
    pub query: String,
    pub selected_index: usize,
}

impl PaletteState {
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

    pub fn filtered_commands(&self) -> Vec<PaletteCommand> {
        filter_commands(&self.query, command_catalog())
    }

    pub fn selected_action(&self) -> Option<PaletteAction> {
        let matches = self.filtered_commands();
        matches
            .get(self.selected_index.min(matches.len().saturating_sub(1)))
            .map(|cmd| cmd.action.clone())
    }
}

/// Builds the full catalog of Command Palette actions.
pub fn command_catalog() -> Vec<PaletteCommand> {
    let mut cmds = vec![
        PaletteCommand {
            id: "open-mfr-file".into(),
            title: "Open .mfr File...".into(),
            category: "File",
            shortcut: Some("Cmd/Ctrl+O"),
            keywords: "open file mfr json load disk".into(),
            action: PaletteAction::OpenMfrFile,
        },
        PaletteCommand {
            id: "open-recent-library".into(),
            title: "Open Recent MFRs / Search Library...".into(),
            category: "Library",
            shortcut: Some("Cmd/Ctrl+Shift+O"),
            keywords: "open recent library search documents switch mfr".into(),
            action: PaletteAction::OpenRecentLibrary,
        },
        PaletteCommand {
            id: "save-mfr-file".into(),
            title: "Save .mfr File".into(),
            category: "File",
            shortcut: Some("Cmd/Ctrl+S"),
            keywords: "save mfr file disk write".into(),
            action: PaletteAction::SaveMfrFile,
        },
        PaletteCommand {
            id: "save-mfr-file-as".into(),
            title: "Save As .mfr...".into(),
            category: "File",
            shortcut: Some("Cmd/Ctrl+Shift+S"),
            keywords: "save as mfr file export copy disk".into(),
            action: PaletteAction::SaveMfrFileAs,
        },
        PaletteCommand {
            id: "open-people-modal".into(),
            title: "People / Signature Block Picker...".into(),
            category: "People",
            shortcut: Some("Cmd/Ctrl+Shift+P"),
            keywords: "people directory signature block insert author rank".into(),
            action: PaletteAction::OpenPeopleModal,
        },
        PaletteCommand {
            id: "run-setup-wizard".into(),
            title: "Run Setup Wizard...".into(),
            category: "People",
            shortcut: None,
            keywords: "setup wizard onboarding profile default author cadet usafa squadron letterhead first run".into(),
            action: PaletteAction::RunSetupWizard,
        },
        PaletteCommand {
            id: "check-for-updates".into(),
            title: "Check for Updates".into(),
            category: "App",
            shortcut: None,
            keywords: "update upgrade new version release download install".into(),
            action: PaletteAction::CheckForUpdates,
        },
        PaletteCommand {
            id: "undo-document".into(),
            title: "Undo Last Document Change".into(),
            category: "Edit",
            shortcut: Some("Cmd/Ctrl+Z"),
            keywords: "undo revert history back".into(),
            action: PaletteAction::UndoDocument,
        },
        PaletteCommand {
            id: "redo-document".into(),
            title: "Redo Document Change".into(),
            category: "Edit",
            shortcut: Some("Cmd/Ctrl+Shift+Z"),
            keywords: "redo restore history forward".into(),
            action: PaletteAction::RedoDocument,
        },
        PaletteCommand {
            id: "copy-mcp-config".into(),
            title: "Copy MCP Config".into(),
            category: "MCP",
            shortcut: None,
            keywords: "copy mcp config model context protocol json claude cursor t3 agent server".into(),
            action: PaletteAction::CopyMcpConfig,
        },
        PaletteCommand {
            id: "template-gallery".into(),
            title: "New Document from Template...".into(),
            category: "Templates",
            shortcut: Some("Cmd/Ctrl+N"),
            keywords: "new template gallery blank mfr memo".into(),
            action: PaletteAction::OpenTemplateGallery,
        },
        PaletteCommand {
            id: "save-as-template".into(),
            title: "Save Current Document as Template...".into(),
            category: "Templates",
            shortcut: None,
            keywords: "custom template save reusable".into(),
            action: PaletteAction::SaveAsTemplate,
        },
        PaletteCommand {
            id: "toggle-diagnostics".into(),
            title: "Toggle Tongue & Quill Diagnostics Drawer".into(),
            category: "Linter",
            shortcut: Some("Cmd/Ctrl+Shift+D"),
            keywords: "lint errors warnings afh 33-337 problems drawer".into(),
            action: PaletteAction::ToggleDiagnosticsDrawer,
        },
        PaletteCommand {
            id: "fix-all-safe".into(),
            title: "Auto-Fix All Safe Tongue & Quill Issues".into(),
            category: "Linter",
            shortcut: None,
            keywords: "fix all auto lint compliant".into(),
            action: PaletteAction::FixAllSafe,
        },
        PaletteCommand {
            id: "fix-title-case".into(),
            title: "Convert SUBJECT: to AFH 33-337 Title Case".into(),
            category: "Linter",
            shortcut: None,
            keywords: "subject title case capitalize header".into(),
            action: PaletteAction::ApplyFix(FixAction::TitleCaseSubject),
        },
        PaletteCommand {
            id: "insert-contact-para".into(),
            title: "Insert Standard Contact Paragraph".into(),
            category: "Document",
            shortcut: None,
            keywords: "contact dsn email questions final paragraph".into(),
            action: PaletteAction::ApplyFix(FixAction::InsertContactTemplate),
        },
        PaletteCommand {
            id: "toggle-authority-line".into(),
            title: "Toggle Authority Line (FOR THE COMMANDER)".into(),
            category: "Document",
            shortcut: None,
            keywords: "authority for the commander closing signature".into(),
            action: PaletteAction::ToggleAuthorityLine,
        },
        PaletteCommand {
            id: "toggle-signed-stamp".into(),
            title: "Toggle Electronic //SIGNED// Stamp".into(),
            category: "Document",
            shortcut: None,
            keywords: "signed electronic stamp signature".into(),
            action: PaletteAction::ToggleElectronicSignedStamp,
        },
        PaletteCommand {
            id: "letterhead-computer".into(),
            title: "Letterhead: Computer-Generated Air Force".into(),
            category: "Format",
            shortcut: None,
            keywords: "letterhead copperplate department air force".into(),
            action: PaletteAction::SetLetterheadMode(LetterheadMode::ComputerGenerated),
        },
        PaletteCommand {
            id: "letterhead-preprinted".into(),
            title: "Letterhead: Pre-Printed Stationery Reserve".into(),
            category: "Format",
            shortcut: None,
            keywords: "letterhead preprinted reserve stationery".into(),
            action: PaletteAction::SetLetterheadMode(LetterheadMode::PrePrintedReserve),
        },
        PaletteCommand {
            id: "letterhead-plain".into(),
            title: "Letterhead: Plain Bond Paper (No Letterhead)".into(),
            category: "Format",
            shortcut: None,
            keywords: "letterhead plain bond none".into(),
            action: PaletteAction::SetLetterheadMode(LetterheadMode::PlainBond),
        },
        PaletteCommand {
            id: "letterhead-cycle".into(),
            title: "Letterhead: Cycle Mode (Computer -> Reserve -> Plain)".into(),
            category: "Format",
            shortcut: None,
            keywords: "letterhead cycle switch mode".into(),
            action: PaletteAction::CycleLetterheadMode,
        },
        PaletteCommand {
            id: "toggle-seal".into(),
            title: "Toggle DoD / USAF Seal on Letterhead".into(),
            category: "Format",
            shortcut: None,
            keywords: "seal emblem logo letterhead".into(),
            action: PaletteAction::ToggleSeal,
        },
        PaletteCommand {
            id: "toggle-auto-margins".into(),
            title: "Toggle Dynamic Margins vs Strict 1.0\" Margins".into(),
            category: "Format",
            shortcut: None,
            keywords: "margins dynamic strict 1 inch layout".into(),
            action: PaletteAction::ToggleAutoMargins,
        },
        PaletteCommand {
            id: "toggle-autofit-font".into(),
            title: "Toggle Auto-Fit Font Scaling (12pt -> 11pt -> 10pt)".into(),
            category: "Format",
            shortcut: None,
            keywords: "font size orphan signature autofit scale".into(),
            action: PaletteAction::ToggleAutoFitFont,
        },
        PaletteCommand {
            id: "toggle-two-page-numbers".into(),
            title: "Toggle Page Numbers on 2-Page Memorandums".into(),
            category: "Format",
            shortcut: None,
            keywords: "page number continuation header".into(),
            action: PaletteAction::ToggleTwoPageNumbers,
        },
        PaletteCommand {
            id: "date-mil-long".into(),
            title: "Date Format: Military Long (15 October 2026)".into(),
            category: "Format",
            shortcut: None,
            keywords: "date format military long".into(),
            action: PaletteAction::SetDateFormat(DateFormat::MilitaryLong),
        },
        PaletteCommand {
            id: "date-mil-short".into(),
            title: "Date Format: Military Short (15 Oct 26)".into(),
            category: "Format",
            shortcut: None,
            keywords: "date format military short".into(),
            action: PaletteAction::SetDateFormat(DateFormat::MilitaryShort),
        },
        PaletteCommand {
            id: "date-civilian".into(),
            title: "Date Format: Civilian (October 15, 2026)".into(),
            category: "Format",
            shortcut: None,
            keywords: "date format civilian".into(),
            action: PaletteAction::SetDateFormat(DateFormat::Civilian),
        },
        PaletteCommand {
            id: "kind-mfr-sep".into(),
            title: "Switch Type: Separate-Page MFR".into(),
            category: "Document",
            shortcut: None,
            keywords: "kind type separate page mfr record".into(),
            action: PaletteAction::SetDocumentKind(DocumentKind::MfrSeparatePage),
        },
        PaletteCommand {
            id: "kind-official".into(),
            title: "Switch Type: Official Memorandum".into(),
            category: "Document",
            shortcut: None,
            keywords: "kind type official memorandum from".into(),
            action: PaletteAction::SetDocumentKind(DocumentKind::OfficialMemo),
        },
        PaletteCommand {
            id: "kind-inturn".into(),
            title: "Switch Type: IN TURN Memorandum".into(),
            category: "Document",
            shortcut: None,
            keywords: "kind type in turn coordination routing".into(),
            action: PaletteAction::SetDocumentKind(DocumentKind::InTurnMemo),
        },
        PaletteCommand {
            id: "kind-indorsement".into(),
            title: "Switch Type: Indorsement Memorandum".into(),
            category: "Document",
            shortcut: None,
            keywords: "kind type indorsement 1st ind".into(),
            action: PaletteAction::SetDocumentKind(DocumentKind::IndorsementMemo),
        },
        PaletteCommand {
            id: "kind-explanatory".into(),
            title: "Switch Type: Explanatory Note MFR".into(),
            category: "Document",
            shortcut: None,
            keywords: "kind type explanatory note mfr".into(),
            action: PaletteAction::SetDocumentKind(DocumentKind::MfrExplanatoryNote),
        },
        PaletteCommand {
            id: "kind-compact".into(),
            title: "Switch Type: Compact Note MFR".into(),
            category: "Document",
            shortcut: None,
            keywords: "kind type compact note mr".into(),
            action: PaletteAction::SetDocumentKind(DocumentKind::MfrCompactNote),
        },
        PaletteCommand {
            id: "toggle-sidebar".into(),
            title: "Toggle Left Rail / Sidebar".into(),
            category: "View",
            shortcut: Some("Cmd/Ctrl+B"),
            keywords: "sidebar rail panel hide show".into(),
            action: PaletteAction::ToggleSidebar,
        },
        PaletteCommand {
            id: "toggle-preview".into(),
            title: "Toggle Structured Field Panel".into(),
            category: "View",
            shortcut: Some("Cmd/Ctrl+\\"),
            keywords: "field panel structured form preview split pane".into(),
            action: PaletteAction::TogglePreview,
        },
        PaletteCommand {
            id: "toggle-focus".into(),
            title: "Toggle Focus Mode (Distraction-Free Editor)".into(),
            category: "View",
            shortcut: None,
            keywords: "focus distraction free zen".into(),
            action: PaletteAction::ToggleFocusMode,
        },
        PaletteCommand {
            id: "toggle-theme".into(),
            title: "Switch Dark / Light Theme".into(),
            category: "View",
            shortcut: None,
            keywords: "theme dark light appearance color".into(),
            action: PaletteAction::ToggleTheme,
        },
    ];

    for tpl in builtin_templates() {
        cmds.push(PaletteCommand {
            id: format!("tpl-{}", tpl.id),
            title: format!("Template: {}", tpl.name),
            category: "Templates",
            shortcut: None,
            keywords: format!("template {} {}", tpl.description, tpl.kind.display_name()),
            action: PaletteAction::LoadBuiltinTemplate(tpl.id),
        });
    }

    // The browser build has no MCP server and is updated by reloading the page.
    cmds.retain(|c| {
        !(crate::platform::IS_WEB && (c.category == "MCP" || c.action == PaletteAction::CheckForUpdates))
    });
    cmds
}

/// Resolves the path to the local `mfr-mcp` binary, preferring a sibling of the running
/// `mfr-app` executable (e.g. inside `MFR Studio.app/Contents/MacOS/mfr-mcp` or
/// `target/{debug,release}/mfr-mcp`) and falling back to `"mfr-mcp"` on `PATH`.
pub fn resolve_mcp_binary_path() -> String {
    let binary_name = if cfg!(target_os = "windows") {
        "mfr-mcp.exe"
    } else {
        "mfr-mcp"
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(binary_name);
        if sibling.exists() {
            return sibling.to_string_lossy().into_owned();
        }
        // Inside an `.app` bundle or cargo target dir, suggest the sibling path even if
        // `mfr-mcp` hasn't been built yet so the user knows where it will live.
        let dir_str = dir.to_string_lossy();
        if dir_str.contains(".app/Contents/MacOS")
            || dir_str.ends_with("/target/release")
            || dir_str.ends_with("/target/debug")
        {
            return sibling.to_string_lossy().into_owned();
        }
    }
    binary_name.to_string()
}

/// Builds a ready-to-paste JSON MCP server configuration block pointing at `binary_path`.
///
/// Hand-formatted with proper JSON string escaping so `mfr-app` requires zero extra crates.
pub fn build_mcp_config_json(binary_path: &str) -> String {
    let mut escaped = String::with_capacity(binary_path.len());
    for ch in binary_path.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c if c.is_control() => escaped.push_str(&format!("\\u{:04x}", c as u32)),
            c => escaped.push(c),
        }
    }
    format!(
        "{{\n  \"mcpServers\": {{\n    \"mfr-studio\": {{\n      \"command\": \"{escaped}\",\n      \"args\": []\n    }}\n  }}\n}}"
    )
}

/// Hand-written case-insensitive fuzzy subsequence scorer (zero external dependencies).
///
/// Returns `Some(score)` where higher scores indicate better matches:
/// - Exact/substring matches receive a strong bonus.
/// - Word-boundary matches and contiguous character runs score higher than scattered hits.
/// - Returns `None` if `query` is not a subsequence of `haystack`.
pub fn fuzzy_score(query: &str, haystack: &str) -> Option<i32> {
    let q_trimmed = query.trim();
    if q_trimmed.is_empty() {
        return Some(0);
    }

    let q_chars: Vec<char> = q_trimmed.to_lowercase().chars().collect();
    let h_chars: Vec<char> = haystack.to_lowercase().chars().collect();
    if q_chars.len() > h_chars.len() {
        return None;
    }

    let mut score: i32 = 0;
    let mut qi = 0;
    let mut consecutive = 0i32;
    let mut first_match_idx: Option<usize> = None;

    for (hi, &hc) in h_chars.iter().enumerate() {
        if qi < q_chars.len() && hc == q_chars[qi] {
            if first_match_idx.is_none() {
                first_match_idx = Some(hi);
            }
            score += 10;

            // Bonus for start-of-string or word-boundary match
            if hi == 0 {
                score += 25;
            } else {
                let prev = h_chars[hi - 1];
                if matches!(prev, ' ' | '-' | '_' | '/' | ':' | '(' | '.') {
                    score += 18;
                }
            }

            // Bonus for contiguous characters
            consecutive += 1;
            if consecutive > 1 {
                score += 12 * consecutive.min(4);
            }

            qi += 1;
        } else {
            consecutive = 0;
        }
    }

    if qi != q_chars.len() {
        return None;
    }

    // Bonus for exact contiguous substring match
    let q_lower: String = q_chars.iter().collect();
    let h_lower: String = h_chars.iter().collect();
    if h_lower.starts_with(&q_lower) {
        score += 60;
    } else if h_lower.contains(&q_lower) {
        score += 35;
    }

    // Mild preference for earlier matches and tighter haystacks
    if let Some(idx) = first_match_idx {
        score -= (idx as i32).min(30);
    }
    score -= ((h_chars.len() - q_chars.len()) as i32) / 4;

    Some(score)
}

/// Filters and ranks `commands` against `query` using [`fuzzy_score`].
pub fn filter_commands(query: &str, commands: Vec<PaletteCommand>) -> Vec<PaletteCommand> {
    let q = query.trim();
    if q.is_empty() {
        return commands;
    }

    let mut scored: Vec<(i32, usize, PaletteCommand)> = commands
        .into_iter()
        .enumerate()
        .filter_map(|(idx, cmd)| {
            let title_score = fuzzy_score(q, &cmd.title).map(|s| s + 40);
            let combined = format!("{} {} {}", cmd.category, cmd.title, cmd.keywords);
            let combined_score = fuzzy_score(q, &combined);
            let best = match (title_score, combined_score) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }?;
            Some((best, idx, cmd))
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, cmd)| cmd).collect()
}

/// Renders the centered Command Palette modal overlay.
pub fn render_command_palette<V: 'static>(
    state: &PaletteState,
    theme: Theme,
    on_dismiss: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_execute: impl Fn(&mut V, PaletteAction, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let matches = state.filtered_commands();
    let selected = state.selected_index.min(matches.len().saturating_sub(1));
    let on_dismiss = Rc::new(on_dismiss);
    let dismiss_backdrop = Rc::clone(&on_dismiss);
    let dismiss_esc = Rc::clone(&on_dismiss);

    let query_is_empty = state.query.is_empty();
    let query_display = if query_is_empty {
        "Type a command, template, or formatting action...".to_string()
    } else {
        format!("{}│", state.query)
    };

    div()
        .id("palette-backdrop")
        .absolute()
        .inset_0()
        .bg(theme.backdrop())
        .flex()
        .justify_center()
        .items_start()
        .pt(px(72.0))
        .on_click(cx.listener(move |this, _, _, cx| {
            dismiss_backdrop(this, cx);
        }))
        .child(
            div()
                .id("palette-dialog")
                .w(px(580.0))
                .max_h(px(468.0))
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
                // Search header
                .child(
                    div()
                        .px_4()
                        .py(px(12.0))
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
                                .gap(px(10.0))
                                .flex_1()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.accent)
                                        .child("›"),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(if query_is_empty {
                                            theme.text_muted
                                        } else {
                                            theme.text_primary
                                        })
                                        .child(query_display),
                                ),
                        )
                        .child(
                            div()
                                .id("palette-esc-btn")
                                .cursor_pointer()
                                .hover(move |s| s.opacity(0.8))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    dismiss_esc(this, cx);
                                }))
                                .child(render_keycap("Esc", theme)),
                        ),
                )
                // Filtered command list
                .child(
                    div()
                        .id("palette-list")
                        .flex_1()
                        .max_h(px(352.0))
                        .overflow_y_scroll()
                        .p(px(6.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .when(matches.is_empty(), |el| {
                            el.child(
                                div()
                                    .py_8()
                                    .flex()
                                    .justify_center()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child("No matching commands."),
                            )
                        })
                        .children(matches.into_iter().enumerate().map(|(idx, cmd)| {
                            let is_selected = idx == selected;
                            let action = cmd.action.clone();
                            let exec = on_execute.clone();
                            div()
                                .id(SharedString::from(format!("palette-cmd-{}", cmd.id)))
                                .px(px(10.0))
                                .py(px(7.0))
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
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    exec(this, action.clone(), window, cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.0))
                                        .child(
                                            div()
                                                .w(px(72.0))
                                                .flex()
                                                .justify_center()
                                                .px(px(6.0))
                                                .py(px(2.0))
                                                .rounded_sm()
                                                .bg(if is_selected {
                                                    theme.accent_soft()
                                                } else {
                                                    theme.bg_panel
                                                })
                                                .border_1()
                                                .border_color(if is_selected {
                                                    theme.accent_border()
                                                } else {
                                                    theme.border_subtle()
                                                })
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(if is_selected {
                                                    theme.accent
                                                } else {
                                                    theme.text_muted
                                                })
                                                .child(cmd.category),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(if is_selected {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(theme.text_primary)
                                                .child(cmd.title),
                                        ),
                                )
                                .when_some(cmd.shortcut, |el, shortcut| {
                                    el.child(render_keycap(format_shortcut(shortcut), theme))
                                })
                        })),
                )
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
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(render_footer_hint("↑↓", "Navigate", theme))
                                .child(render_footer_hint("↵", "Run", theme))
                                .child(render_footer_hint("Esc", "Close", theme)),
                        )
                        .child(render_keycap(format_shortcut("Cmd/Ctrl+K"), theme)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_score_ranks_prefix_above_scattered_subsequence() {
        let prefix = fuzzy_score("theme", "Theme Switcher").unwrap();
        let scattered = fuzzy_score("theme", "Toggle Header Margins Everywhere").unwrap();
        assert!(prefix > scattered);
    }

    #[test]
    fn fuzzy_score_is_case_insensitive_and_rejects_non_matches() {
        assert!(fuzzy_score("AFH", "Toggle afh 33-337 diagnostics").is_some());
        assert!(fuzzy_score("zzz", "Toggle Dark / Light Theme").is_none());
        assert_eq!(fuzzy_score("   ", "Anything"), Some(0));
    }

    #[test]
    fn filter_commands_finds_expected_actions() {
        let results = filter_commands("title case", command_catalog());
        assert!(!results.is_empty());
        assert_eq!(
            results[0].action,
            PaletteAction::ApplyFix(FixAction::TitleCaseSubject)
        );

        let dark_results = filter_commands("dark theme", command_catalog());
        assert!(!dark_results.is_empty());
        assert_eq!(dark_results[0].action, PaletteAction::ToggleTheme);
    }

    #[test]
    fn palette_state_selection_wraps_and_resets_on_edit() {
        let mut state = PaletteState::default();
        let total = state.filtered_commands().len();
        assert!(total > 20);

        state.move_selection(-1, total);
        assert_eq!(state.selected_index, total - 1);

        state.move_selection(1, total);
        assert_eq!(state.selected_index, 0);

        state.push_str("diag");
        assert_eq!(state.query, "diag");
        assert_eq!(state.selected_index, 0);
        assert_eq!(
            state.selected_action(),
            Some(PaletteAction::ToggleDiagnosticsDrawer)
        );

        state.backspace();
        assert_eq!(state.query, "dia");
        state.reset();
        assert!(state.query.is_empty());
    }

    #[test]
    fn copy_mcp_config_command_and_json_output() {
        let results = filter_commands("copy mcp", command_catalog());
        assert!(!results.is_empty());
        assert_eq!(results[0].action, PaletteAction::CopyMcpConfig);

        let json = build_mcp_config_json("/Applications/MFR Studio.app/Contents/MacOS/mfr-mcp");
        assert!(json.contains("\"mcpServers\""));
        assert!(json.contains("\"mfr-studio\""));
        assert!(json.contains("/Applications/MFR Studio.app/Contents/MacOS/mfr-mcp"));
        assert!(json.contains("\"args\": []"));

        // Verify Windows backslash escaping produces valid JSON.
        let win_json = build_mcp_config_json(r#"C:\Tools\mfr-mcp.exe"#);
        assert!(win_json.contains(r#"C:\\Tools\\mfr-mcp.exe"#));
    }

    #[test]
    fn palette_shortcuts_match_global_bindings() {
        let catalog = command_catalog();
        let shortcut_for = |id: &str| {
            catalog
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.shortcut)
        };
        assert_eq!(shortcut_for("open-mfr-file"), Some("Cmd/Ctrl+O"));
        assert_eq!(shortcut_for("open-recent-library"), Some("Cmd/Ctrl+Shift+O"));
        assert_eq!(shortcut_for("save-mfr-file"), Some("Cmd/Ctrl+S"));
        assert_eq!(shortcut_for("save-mfr-file-as"), Some("Cmd/Ctrl+Shift+S"));
        assert_eq!(shortcut_for("open-people-modal"), Some("Cmd/Ctrl+Shift+P"));
        assert_eq!(shortcut_for("undo-document"), Some("Cmd/Ctrl+Z"));
        assert_eq!(shortcut_for("redo-document"), Some("Cmd/Ctrl+Shift+Z"));
    }
}
