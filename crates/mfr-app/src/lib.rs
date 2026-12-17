//! MFR Studio desktop + web UI (GPUI). `run` starts the native app (see `main.rs`);
//! `run_web` starts the same UI in a browser canvas (see the `mfr-web` crate).

mod canvas;
mod diagnostics;
mod editor;
mod landing;
mod mfr_file;
mod modals;
mod platform;
mod preview;
mod seal;
mod text_input;
mod theme;
#[cfg(not(target_family = "wasm"))]
mod updater;
mod workspace;

#[cfg(feature = "parity")]
mod parity;
#[cfg(feature = "screenshot")]
mod screenshot;

#[cfg(not(target_family = "wasm"))]
use std::{cell::RefCell, path::PathBuf, rc::Rc};

use gpui::{App, Focusable, KeyBinding, TitlebarOptions, WindowOptions, actions, prelude::*};
#[cfg(not(target_family = "wasm"))]
use gpui::{
    AsyncApp, Bounds, Menu, MenuItem, OsAction, WeakEntity, WindowBounds, px, size,
};

use crate::modals::export_sign::OpenExport;
#[cfg(not(target_family = "wasm"))]
use crate::workspace::GoHome;
use crate::preview::{ToggleGuides, ZoomFit, ZoomIn, ZoomOut};
use crate::workspace::{
    DismissOverlay, OpenCommandPalette, OpenMfrFile, OpenPeopleModal, OpenRecentLibrary,
    OpenSettings, OpenTemplateGallery, RedoDocument, SaveMfrFile, SaveMfrFileAs,
    ToggleDiagnosticsDrawer, TogglePreview, ToggleSidebar, UndoDocument, WorkspaceView,
};

actions!(mfr_app, [Quit]);

/// Platform shortcut modifier: Cmd on macOS (including browsers running on a Mac), Ctrl
/// elsewhere.
macro_rules! bind {
    ($keys:literal) => {
        if platform::is_mac() {
            concat!("cmd-", $keys)
        } else {
            concat!("ctrl-", $keys)
        }
    };
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(bind!("="), ZoomIn, Some("Workspace")),
        KeyBinding::new(bind!("+"), ZoomIn, Some("Workspace")),
        KeyBinding::new(bind!("-"), ZoomOut, Some("Workspace")),
        KeyBinding::new(bind!("0"), ZoomFit, Some("Workspace")),
        KeyBinding::new(bind!("shift-g"), ToggleGuides, Some("Workspace")),
        KeyBinding::new(bind!("e"), OpenExport, Some("Workspace")),
        KeyBinding::new(bind!(","), OpenSettings, Some("Workspace")),
        KeyBinding::new(bind!("s"), SaveMfrFile, Some("Workspace")),
        KeyBinding::new(bind!("shift-s"), SaveMfrFileAs, Some("Workspace")),
        KeyBinding::new(bind!("o"), OpenMfrFile, Some("Workspace")),
        KeyBinding::new(bind!("shift-o"), OpenRecentLibrary, Some("Workspace")),
        KeyBinding::new(bind!("shift-p"), OpenPeopleModal, Some("Workspace")),
        KeyBinding::new(bind!("k"), OpenCommandPalette, Some("Workspace")),
        KeyBinding::new(bind!("n"), OpenTemplateGallery, Some("Workspace")),
        KeyBinding::new(bind!("shift-d"), ToggleDiagnosticsDrawer, Some("Workspace")),
        KeyBinding::new(bind!("b"), ToggleSidebar, Some("Workspace")),
        KeyBinding::new(bind!("\\"), TogglePreview, Some("Workspace")),
        KeyBinding::new(bind!("z"), UndoDocument, Some("Workspace")),
        KeyBinding::new(bind!("shift-z"), RedoDocument, Some("Workspace")),
        KeyBinding::new("escape", DismissOverlay, Some("Workspace")),
        KeyBinding::new(bind!("q"), Quit, None),
    ]);
    if !platform::is_mac() {
        cx.bind_keys([KeyBinding::new("ctrl-y", RedoDocument, Some("Workspace"))]);
    }
}

/// Native menu bar: Quit, Settings, File (.mfr Save/Open + Export), Edit, View.
#[cfg(not(target_family = "wasm"))]
fn set_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("MFR Studio").items([
            MenuItem::action("Settings\u{2026}", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit MFR Studio", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("Home / Landing", GoHome),
            MenuItem::separator(),
            MenuItem::action("New from Template\u{2026}", OpenTemplateGallery),
            MenuItem::action("Open .mfr\u{2026}", OpenMfrFile),
            MenuItem::action("Open Recent\u{2026}", OpenRecentLibrary),
            MenuItem::separator(),
            MenuItem::action("Save", SaveMfrFile),
            MenuItem::action("Save As .mfr\u{2026}", SaveMfrFileAs),
            MenuItem::separator(),
            MenuItem::action("Export\u{2026}", OpenExport),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", text_input::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", text_input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", text_input::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", text_input::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", text_input::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", text_input::SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([
            MenuItem::action("Command Palette", OpenCommandPalette),
            MenuItem::separator(),
            MenuItem::action("Toggle Library Rail", ToggleSidebar),
            MenuItem::action("Toggle Field Panel", TogglePreview),
            MenuItem::action("Toggle Diagnostics", ToggleDiagnosticsDrawer),
            MenuItem::separator(),
            MenuItem::action("Zoom In", ZoomIn),
            MenuItem::action("Zoom Out", ZoomOut),
            MenuItem::action("Fit Page Width", ZoomFit),
            MenuItem::action("Toggle Margin Guides", ToggleGuides),
        ]),
    ]);
}

#[cfg(not(target_family = "wasm"))]
type ActiveWorkspaceSlot = Rc<RefCell<Option<(WeakEntity<WorkspaceView>, AsyncApp)>>>;

/// `mfr-app --update`: checks for and installs an update without opening a window.
#[cfg(not(target_family = "wasm"))]
fn run_cli_update() -> std::process::ExitCode {
    use std::process::ExitCode;
    if !updater::supported() {
        eprintln!("This is a development build; only release builds from GitHub update themselves.");
        return ExitCode::FAILURE;
    }
    match updater::check() {
        Ok(None) => {
            println!("MFR Studio {} is up to date.", updater::CURRENT_VERSION);
            ExitCode::SUCCESS
        }
        Ok(Some(release)) => {
            println!("Installing MFR Studio {}...", release.version);
            match updater::install(&release) {
                Ok(()) => {
                    println!("Updated to {}. Restart MFR Studio to use it.", release.version);
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("Update failed: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(err) => {
            eprintln!("Update check failed: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Starts the native desktop app.
#[cfg(not(target_family = "wasm"))]
pub fn run() -> std::process::ExitCode {
    updater::init_at_launch();
    if std::env::args().skip(1).any(|a| a == "--update") {
        return run_cli_update();
    }
    let mut initial_cli_paths = mfr_file::extract_cli_mfr_paths(std::env::args());
    if initial_cli_paths.is_empty()
        && let Some(path) = landing::parse_cli_mfr_arg(std::env::args())
    {
        initial_cli_paths.push(path);
    }
    let pending_open_paths: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(initial_cli_paths));
    let active_workspace: ActiveWorkspaceSlot = Rc::new(RefCell::new(None));

    let app = gpui_platform::application();
    {
        let pending = pending_open_paths.clone();
        let active = active_workspace.clone();
        app.on_open_urls(move |urls| {
            let paths: Vec<PathBuf> = urls
                .into_iter()
                .filter_map(|u| mfr_file::parse_open_url(&u))
                .collect();
            if paths.is_empty() {
                return;
            }
            if let Some((weak_ws, async_app)) = active.borrow().clone() {
                let foreground = async_app.foreground_executor().clone();
                foreground
                    .spawn(async move {
                        async_app.update(|cx| {
                            if let Some(ws) = weak_ws.upgrade() {
                                ws.update(cx, |ws, cx| {
                                    for path in paths {
                                        ws.open_mfr_file_path(path, cx);
                                    }
                                });
                            }
                            cx.activate(true);
                        });
                    })
                    .detach();
            } else {
                pending.borrow_mut().extend(paths);
            }
        });
    }

    app.run(move |cx: &mut App| {
        // Parity runs can render with the browser build's embedded fonts for a strict
        // pixel comparison against the web build.
        #[cfg(feature = "parity")]
        if std::env::var("MFR_PARITY_FONTS").as_deref() == Ok("embedded") {
            platform::fonts::use_embedded(cx);
        }
        // Linux rarely has Times New Roman installed: use the metric-compatible embedded set.
        #[cfg(target_os = "linux")]
        platform::fonts::use_embedded(cx);
        bind_keys(cx);
        text_input::bind_keys(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        set_menus(cx);
        // Single-window app: closing the window quits instead of leaving a headless process.
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let headless_screenshot =
            cfg!(feature = "screenshot") && std::env::var_os("MFR_SCREENSHOT").is_some();
        if !headless_screenshot {
            cx.activate(true);
        }
        // The workspace applies the saved Settings -> Updates preference when it loads.
        updater::Updater::init(!headless_screenshot, cx);

        let bounds = if headless_screenshot {
            // Place off-screen and unfocused so agent screenshots never pop up over the user's work.
            Bounds::new(gpui::point(px(-10000.0), px(-10000.0)), size(px(1280.0), px(820.0)))
        } else {
            Bounds::centered(None, size(px(1280.0), px(820.0)), cx)
        };
        let pending_for_window = pending_open_paths.clone();
        let active_for_window = active_workspace.clone();
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.0), px(520.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("MFR Studio".into()),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                focus: !headless_screenshot,
                app_id: Some("mil.mfrstudio.app".into()),
                ..Default::default()
            },
            move |window, cx| {
                let mut initial_paths: Vec<PathBuf> =
                    pending_for_window.borrow_mut().drain(..).collect();
                let first_file = if initial_paths.is_empty() {
                    None
                } else {
                    Some(initial_paths.remove(0))
                };
                let view = cx.new(|cx| WorkspaceView::new_with_file(first_file, window, cx));
                if !initial_paths.is_empty() {
                    view.update(cx, |ws, cx| {
                        for path in initial_paths {
                            ws.open_mfr_file_path(path, cx);
                        }
                    });
                }
                *active_for_window.borrow_mut() = Some((view.downgrade(), cx.to_async()));
                let handle = view.focus_handle(cx);
                window.focus(&handle, cx);
                view
            },
        );
        #[cfg(feature = "screenshot")]
        screenshot::schedule(window, cx);
        #[cfg(not(feature = "screenshot"))]
        window.detach();
    });
    std::process::ExitCode::SUCCESS
}

/// Starts MFR Studio in the browser: one full-page canvas, data in `localStorage`.
#[cfg(target_family = "wasm")]
pub fn run_web() {
    gpui_platform::web_init();
    platform::init_web();
    gpui_platform::single_threaded_web().run(|cx: &mut App| {
        platform::load_web_fonts(cx);
        bind_keys(cx);
        text_input::bind_keys(cx);
        let window = cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("MFR Studio".into()),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(|cx| WorkspaceView::new_with_file(None, window, cx));
                let handle = view.focus_handle(cx);
                window.focus(&handle, cx);
                view
            },
        );
        #[cfg(feature = "parity")]
        parity::schedule_web(window, cx);
        #[cfg(not(feature = "parity"))]
        window.detach();
    });
}
