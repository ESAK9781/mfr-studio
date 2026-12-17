//! Native ↔ web parity fixtures (`--features parity`).
//!
//! Both builds start from the same in-memory library (seeded demo documents and signer, no
//! first-run wizard), so a scenario can drive each one into the same UI state:
//!
//! * [`apply_states`] — named states (`setup`, `doc`, `export`, ...), shared by the native
//!   screenshot harness (`MFR_SCREENSHOT_STATE`) and the web build (`?state=` URL parameter).
//! * [`dump`] — a JSON snapshot of the observable app state (document, settings, people,
//!   layout, diagnostics, open overlays). The native harness writes it to
//!   `MFR_SCREENSHOT_DUMP`; the web build publishes it as `window.__mfrParity`.
//!
//! `tests/parity/run.mjs` runs every scenario on both platforms and compares the dumps and the
//! screenshots.

use gpui::{App, Context, Window};

use crate::canvas::Block;
use crate::modals::people::InsertTarget;
use crate::modals::settings::SettingsTab;
use crate::workspace::{WorkspaceScreen, WorkspaceView};

/// Applies comma-separated named states in order (e.g. `light,paragraph,guides`). Any state
/// other than the landing / theme / setup ones opens the Document screen first.
pub fn apply_states(ws: &mut WorkspaceView, states: &str, window: &mut Window, cx: &mut Context<WorkspaceView>) {
    for state in states.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if !matches!(
            state,
            "landing" | "landing_light" | "light" | "setup" | "setup_review" | "setup_banner"
        ) {
            ws.screen = WorkspaceScreen::Document;
        }
        match state {
            "landing" => ws.screen = WorkspaceScreen::Landing,
            "setup_banner" => {
                ws.screen = WorkspaceScreen::Landing;
                ws.app_settings.setup_status = mfr_store::SetupStatus::Deferred;
            }
            "landing_light" | "light" | "document_light" => {
                ws.theme = crate::theme::Theme::light();
            }
            "palette" => ws.open_command_palette(),
            "setup" => {
                ws.screen = WorkspaceScreen::Landing;
                ws.open_setup_wizard(window, cx);
            }
            "setup_review" => {
                ws.screen = WorkspaceScreen::Landing;
                ws.open_setup_wizard(window, cx);
                if let Some(w) = ws.setup_wizard.clone() {
                    w.update(cx, |w, cx| w.screenshot_cadet_review(cx));
                }
            }
            "templates" => ws.open_template_gallery(),
            "library" => ws.open_recent_library(),
            "diagnostics" => ws.show_diagnostics = true,
            #[cfg(not(target_family = "wasm"))]
            "update_ready" if cx.has_global::<crate::updater::Updater>() => {
                cx.global_mut::<crate::updater::Updater>().state =
                    crate::updater::UpdateState::Ready("0.2.0".into());
            }
            "people" => ws.open_people_modal(InsertTarget::Signature, window, cx),
            "settings" => ws.open_settings_tab(SettingsTab::DefaultsHeader, window, cx),
            "settings-people" => ws.open_settings_tab(SettingsTab::People, window, cx),
            "settings-mcp" => ws.open_settings_tab(SettingsTab::McpFiles, window, cx),
            "settings-light" => {
                ws.set_dark_mode(false);
                ws.open_settings_tab(SettingsTab::DefaultsHeader, window, cx);
            }
            "export" => ws.open_export(window, cx),
            "focus" => {
                ws.show_sidebar = false;
                ws.show_fields = false;
            }
            "rail" => ws.show_sidebar = true,
            "fields" => ws.show_fields = true,
            "kind" => ws.kind_menu_open = true,
            "guides" => ws.preview.show_guides = true,
            "official" => {
                ws.document
                    .set_document_kind(mfr_core::DocumentKind::OfficialMemo, None);
                ws.recompute();
            }
            "longsig" | "dualsig" => {
                ws.document
                    .set_document_kind(mfr_core::DocumentKind::OfficialMemo, None);
                let long = |name: &str| mfr_core::SignatureBlock {
                    name_line: name.into(),
                    title_or_office_line:
                        "Deputy Chief of Staff for Strategic Plans, Programs, and Requirements Integration"
                            .into(),
                    organization_line: Some(
                        "Headquarters Air Combat Command, Joint Base Langley-Eustis, Virginia".into(),
                    ),
                    electronic_signed_stamp: state == "dualsig",
                    person_id: None,
                };
                ws.document.authority_line = Some("FOR THE COMMANDER".into());
                ws.document.signature =
                    Some(long("MARTEL R. WESTHALLER III, Brigadier General, USAF, MC"));
                if state == "dualsig" {
                    ws.document.dual_signature_left =
                        Some(long("ELLEN C. CAMPANA-MONTGOMERY, Colonel, USAF, BSC"));
                }
                ws.recompute();
            }
            "unitseal" => {
                // A packaged squadron patch: resolves identically on native and web.
                let key = "builtin:usafa/cs21".to_string();
                ws.document.letterhead.unit_seal_path = Some(key.clone());
                ws.app_settings.default_unit_seal_path = Some(key);
                ws.recompute();
            }
            "subject" => ws.focus_editor_field(Block::Subject, cx),
            "signature" => ws.focus_editor_field(Block::Signature, cx),
            "paragraph" => {
                let doc = &ws.document;
                if let Some(p) = doc.paragraphs.get(1).or(doc.paragraphs.first()) {
                    let block = Block::Paragraph(p.id);
                    ws.focus_editor_field(block, cx);
                }
            }
            _ => {}
        }
    }
    cx.notify();
    window.refresh();
}

/// JSON snapshot of the observable app state. Ids and timestamps are included; the comparison
/// script normalizes them because each run generates its own.
pub fn dump(ws: &WorkspaceView, cx: &App) -> String {
    let rendered: Vec<serde_json::Value> = ws
        .rendered
        .pages
        .iter()
        .flat_map(|page| page.elements.iter())
        .map(|el| {
            serde_json::json!({
                "text": el.text,
                "x": (el.x_pt * 10.0).round() / 10.0,
                "y": (el.y_pt * 10.0).round() / 10.0,
                "size": el.font_size_pt,
            })
        })
        .collect();
    let setup_step = ws
        .setup_wizard
        .as_ref()
        .map(|w| w.read(cx).step_name());
    serde_json::json!({
        "screen": format!("{:?}", ws.screen),
        "modal": ws.active_modal.map(|m| format!("{m:?}")),
        "setup_step": setup_step,
        "dark": ws.theme.is_dark,
        "show_sidebar": ws.show_sidebar,
        "show_fields": ws.show_fields,
        "show_diagnostics": ws.show_diagnostics,
        "status": ws.save_status,
        "document": ws.document,
        "settings": ws.app_settings,
        "people": ws.cached_people,
        "recent_subjects": ws.recent_documents.iter().map(|d| d.subject.clone()).collect::<Vec<_>>(),
        "layout": {
            "pages": ws.layout.page_count,
            "font_size_pt": ws.layout.font_size_pt,
            "signature_orphaned": ws.layout.signature_orphaned,
        },
        "rendered": rendered,
        "diagnostics": ws.diagnostics.iter().map(|d| d.rule_id).collect::<Vec<_>>(),
    })
    .to_string()
}

/// Web parity hooks: applies `?state=` once the window is up, then publishes [`dump`] as
/// `window.__mfrParity` (and `window.__mfrParityReady = true`) every 100 ms.
#[cfg(target_family = "wasm")]
pub fn schedule_web(
    window: gpui::Task<gpui::Result<gpui::WindowHandle<WorkspaceView>>>,
    cx: &mut App,
) {
    use std::time::Duration;
    use wasm_bindgen::JsValue;

    let state = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok())
        .and_then(|p| p.get("state"))
        .unwrap_or_default();
    cx.spawn(async move |cx| {
        let Ok(handle) = window.await else {
            return;
        };
        cx.background_executor().timer(Duration::from_millis(300)).await;
        let _ = handle.update(cx, |ws, window, cx| apply_states(ws, &state, window, cx));
        let Some(global) = web_sys::window() else {
            return;
        };
        loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            let Ok(json) = handle.update(cx, |ws, _, cx| dump(ws, cx)) else {
                return;
            };
            let _ = js_sys::Reflect::set(&global, &"__mfrParity".into(), &JsValue::from_str(&json));
            let _ = js_sys::Reflect::set(&global, &"__mfrParityReady".into(), &JsValue::TRUE);
        }
    })
    .detach();
}
