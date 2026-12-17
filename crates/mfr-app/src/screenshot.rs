//! Dev-only visual verification hook (enabled with `--features screenshot`).
//!
//! `MFR_SCREENSHOT=/path/out.png` renders the live window to a PNG with GPUI's
//! offscreen renderer and quits. `MFR_SCREENSHOT_STATE` optionally opens an
//! overlay first (comma-separated states combine): `landing`, `setup` (first-run wizard), `setup_review`,
//! `setup_banner` (landing with the "finish setup" banner), `doc`, `palette`, `templates`, `people`, `export`,
//! `library`, `diagnostics`, `update_ready` (update-installed banner), `focus` (no side panels), `rail`, `fields`, `kind`, `guides`,
//! `official`, `light`, `unitseal`, `longsig` / `dualsig` (long single / long dual signature blocks), and inline canvas editing of `subject`, `paragraph`, `signature`.
//! Optional input simulation: `MFR_SCREENSHOT_SIZE=WxH`, `MFR_SCREENSHOT_CLICK=x,y`,
//! `MFR_SCREENSHOT_SCROLL=x,y,dy`, `MFR_SCREENSHOT_KEYS="cmd-a h i"`.
//! `MFR_SCREENSHOT_STEPS` replays scripted input after the states (see [`run_step`]),
//! `MFR_SCREENSHOT_DUMP=/path/state.json` writes [`crate::parity::dump`], and
//! `MFR_PARITY_FONTS=embedded` renders with the browser build's embedded fonts.
//! Runs against an in-memory store, never the user's library.

use std::time::Duration;

use gpui::{App, AppContext as _, AsyncApp, Task, WindowHandle};

use crate::workspace::WorkspaceView;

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
            crate::parity::apply_states(ws, &state, window, cx);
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
        if let Ok(steps) = std::env::var("MFR_SCREENSHOT_STEPS") {
            for step in steps.split('|').map(str::trim).filter(|s| !s.is_empty()) {
                run_step(cx, handle.into(), step).await;
            }
        }
        cx.background_executor().timer(Duration::from_millis(700)).await;
        // Force a fresh frame: the hidden off-screen window may not get display-link redraws
        // (e.g. while the display sleeps), and `render_to_image` reuses the last frame.
        // Second pass: images (seals, patches) decode asynchronously after the first draw.
        settle(cx, handle.into(), 400).await;
        settle(cx, handle.into(), 400).await;
        if let Ok(dump_path) = std::env::var("MFR_SCREENSHOT_DUMP") {
            let _ = handle.update(cx, |ws, _, cx| {
                if let Err(err) = std::fs::write(&dump_path, crate::parity::dump(ws, cx)) {
                    eprintln!("state dump failed: {err}");
                }
            });
        }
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

/// One `MFR_SCREENSHOT_STEPS` step (`|`-separated): `click:x,y`, `keys:cmd-a enter`,
/// `type:literal text`, or `wait:ms`. The web side of the parity suite replays the same steps
/// as real browser input.
async fn run_step(cx: &mut AsyncApp, window: gpui::AnyWindowHandle, step: &str) {
    let (kind, arg) = step.split_once(':').unwrap_or((step, ""));
    match kind {
        "click" => {
            let v: Vec<f32> = arg.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            let [x, y] = v[..] else { return };
            let position = gpui::point(gpui::px(x), gpui::px(y));
            let _ = cx.update_window(window, |_, window, cx| {
                window.simulate_mouse_move(position, cx);
                for down in [true, false] {
                    let event = if down {
                        gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                            button: gpui::MouseButton::Left,
                            position,
                            modifiers: Default::default(),
                            click_count: 1,
                            first_mouse: false,
                        })
                    } else {
                        gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                            button: gpui::MouseButton::Left,
                            position,
                            modifiers: Default::default(),
                            click_count: 1,
                        })
                    };
                    window.dispatch_event(event, cx);
                }
            });
            settle(cx, window, 250).await;
        }
        "keys" => {
            for key in arg.split_whitespace() {
                let Ok(ks) = gpui::Keystroke::parse(Box::leak(key.to_owned().into_boxed_str())) else {
                    continue;
                };
                let _ = cx.update_window(window, move |_, window, cx| {
                    window.dispatch_keystroke(ks, cx);
                    window.refresh();
                });
                settle(cx, window, 90).await;
            }
        }
        "type" => {
            for ch in arg.chars() {
                let ks = gpui::Keystroke {
                    modifiers: Default::default(),
                    key: if ch == ' ' { "space".into() } else { ch.to_lowercase().to_string() },
                    key_char: Some(ch.to_string()),
                };
                let _ = cx.update_window(window, move |_, window, cx| {
                    window.dispatch_keystroke(ks, cx);
                });
            }
            settle(cx, window, 150).await;
        }
        "wait" => {
            let ms = arg.trim().parse().unwrap_or(300);
            settle(cx, window, ms).await;
        }
        _ => eprintln!("unknown screenshot step: {step}"),
    }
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
