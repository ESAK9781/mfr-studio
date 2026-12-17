//! Dev-only visual verification hook (enabled with `--features screenshot`).
//!
//! `MFR_SCREENSHOT=/path/out.png` renders the live window to a PNG with GPUI's
//! offscreen renderer and quits. `MFR_SCREENSHOT_STATE` optionally opens an
//! overlay first (comma-separated states combine): `landing`, `setup` (first-run wizard), `setup_review`,
//! `setup_banner` (landing with the "finish setup" banner), `doc`, `palette`, `templates`, `people`, `export`,
//! `library`, `diagnostics`, `focus` (no side panels), `rail`, `fields`, `kind`, `guides`,
//! `official`, `light`, `unitseal`, `longsig` / `dualsig` (long single / long dual signature blocks), and inline canvas editing of `subject`, `paragraph`, `signature`.
//! Optional input simulation: `MFR_SCREENSHOT_SIZE=WxH`, `MFR_SCREENSHOT_CLICK=x,y`,
//! `MFR_SCREENSHOT_SCROLL=x,y,dy`, `MFR_SCREENSHOT_KEYS="cmd-a h i"`.
//! Runs against an in-memory store, never the user's library.

use std::time::Duration;

use gpui::{App, AppContext as _, AsyncApp, Task, WindowHandle};

use crate::canvas::Block;
use crate::modals::people::InsertTarget;
use crate::modals::settings::SettingsTab;
use crate::workspace::{WorkspaceScreen, WorkspaceView};

pub fn schedule(window: Task<gpui::Result<WindowHandle<WorkspaceView>>>, cx: &mut App) {
    let Ok(path) = std::env::var("MFR_SCREENSHOT") else {
        window.detach();
        return;
    };
    let state = std::env::var("MFR_SCREENSHOT_STATE").unwrap_or_default();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let Ok(handle) = window.await else {
            return;
        };
        if let Ok(sz) = std::env::var("MFR_SCREENSHOT_SIZE") {
            let mut it = sz.split('x').filter_map(|v| v.parse::<f32>().ok());
            if let (Some(w), Some(h)) = (it.next(), it.next()) {
                let _ = handle.update(cx, |_, window, _| {
                    window.resize(gpui::size(gpui::px(w), gpui::px(h)));
                    window.refresh();
                });
            }
        }
        cx.background_executor().timer(Duration::from_millis(600)).await;
        let _ = handle.update(cx, |ws, window, cx| {
            // Comma-separated states combine, e.g. `light,paragraph,guides`. Any state other
            // than the landing/theme ones opens the Document screen first.
            for state in state.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if !matches!(state, "landing" | "landing_light" | "light" | "setup" | "setup_review" | "setup_banner") {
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
                            title_or_office_line: "Deputy Chief of Staff for Strategic Plans, Programs, and Requirements Integration".into(),
                            organization_line: Some("Headquarters Air Combat Command, Joint Base Langley-Eustis, Virginia".into()),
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
                        // Stand-in unit seal (the packaged PNG copied to a temp file).
                        let path = std::env::temp_dir().join("mfr-screenshot-unit-seal.png");
                        if std::fs::write(&path, mfr_core::DAF_SEAL_PNG).is_ok() {
                            let p = path.to_string_lossy().into_owned();
                            ws.document.letterhead.unit_seal_path = Some(p.clone());
                            ws.app_settings.default_unit_seal_path = Some(p);
                            ws.recompute();
                        }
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
        });
        settle(cx, handle.into(), 300).await;
        if let Ok(click) = std::env::var("MFR_SCREENSHOT_CLICK") {
            let mut it = click.split(',').filter_map(|v| v.trim().parse::<f32>().ok());
            if let (Some(x), Some(y)) = (it.next(), it.next()) {
                let position = gpui::point(gpui::px(x), gpui::px(y));
                let _ = cx.update_window(handle.into(), |_, window, cx| {
                    window.simulate_mouse_move(position, cx);
                    window.dispatch_event(
                        gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                            button: gpui::MouseButton::Left,
                            position,
                            modifiers: Default::default(),
                            click_count: 1,
                            first_mouse: false,
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                            button: gpui::MouseButton::Left,
                            position,
                            modifiers: Default::default(),
                            click_count: 1,
                        }),
                        cx,
                    );
                });
                settle(cx, handle.into(), 200).await;
            }
        }
        if let Ok(scroll) = std::env::var("MFR_SCREENSHOT_SCROLL") {
            // x,y,dy — wheel-scroll the element under (x, y) by dy pixels (negative = down).
            let v: Vec<f32> = scroll.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            if let [x, y, dy] = v[..] {
                let position = gpui::point(gpui::px(x), gpui::px(y));
                let _ = cx.update_window(handle.into(), |_, window, cx| {
                    window.simulate_mouse_move(position, cx);
                    window.dispatch_event(
                        gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                            position,
                            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(dy))),
                            modifiers: Default::default(),
                            touch_phase: gpui::TouchPhase::Moved,
                            source: Default::default(),
                        }),
                        cx,
                    );
                });
                settle(cx, handle.into(), 200).await;
            }
        }
        if let Ok(keys) = std::env::var("MFR_SCREENSHOT_KEYS") {
            let keys: Vec<String> = keys.split_whitespace().map(str::to_owned).collect();
            for key in keys {
                let Some(ks) = gpui::Keystroke::parse(Box::leak(key.into_boxed_str())).ok() else {
                    continue;
                };
                let _ = cx.update_window(handle.into(), move |_, window, cx| {
                    window.dispatch_keystroke(ks, cx);
                    window.refresh();
                });
                // Give the window a frame so focus moves (Enter / arrows) land before the next key.
                settle(cx, handle.into(), 90).await;
            }
        }
        cx.background_executor().timer(Duration::from_millis(700)).await;
        // Force a fresh frame: the hidden off-screen window may not get display-link redraws
        // (e.g. while the display sleeps), and `render_to_image` reuses the last frame.
        // Second pass: images (seals, patches) decode asynchronously after the first draw.
        settle(cx, handle.into(), 400).await;
        settle(cx, handle.into(), 400).await;
        let _ = handle.update(cx, |_, window, _| match window.render_to_image() {
            Ok(img) => {
                if let Err(err) = img.save(&path) {
                    eprintln!("screenshot save failed: {err}");
                }
            }
            Err(err) => eprintln!("screenshot render failed: {err}"),
        });
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// Waits `ms`, then forces a fresh frame. The hidden off-screen window may get no display-link
/// redraws (e.g. while the display sleeps), and both click hit-testing and `render_to_image`
/// use the last drawn frame.
async fn settle(cx: &mut AsyncApp, window: gpui::AnyWindowHandle, ms: u64) {
    cx.background_executor().timer(Duration::from_millis(ms)).await;
    let _ = cx.update(|cx| {
        cx.update_window(window, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
    });
}
