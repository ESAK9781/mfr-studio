mod diagnostics;
mod editor;
mod landing;
mod modals;
mod preview;
mod text_input;
mod theme;
mod workspace;

#[cfg(feature = "screenshot")]
mod screenshot;

use gpui::{
    App, Bounds, Focusable, KeyBinding, Menu, MenuItem, OsAction, TitlebarOptions, WindowBounds,
    WindowOptions, actions, prelude::*, px, size,
};

use crate::landing::parse_cli_mfr_arg;
use crate::modals::export_sign::OpenExport;
use crate::preview::{ToggleGuides, ZoomFit, ZoomIn, ZoomOut};
use crate::workspace::{
    DismissOverlay, GoHome, OpenCommandPalette, OpenPeopleModal, OpenRecentLibrary, OpenSettings,
    OpenTemplateGallery, ToggleDiagnosticsDrawer, TogglePreview, ToggleSidebar, WorkspaceView,
};

actions!(mfr_app, [Quit]);

/// Platform shortcut modifier: Cmd on macOS, Ctrl elsewhere.
macro_rules! bind {
    ($keys:literal) => {
        if cfg!(target_os = "macos") {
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
        KeyBinding::new(bind!("shift-s"), OpenPeopleModal, Some("Workspace")),
        KeyBinding::new(bind!("k"), OpenCommandPalette, Some("Workspace")),
        KeyBinding::new(bind!("o"), OpenRecentLibrary, Some("Workspace")),
        KeyBinding::new(bind!("n"), OpenTemplateGallery, Some("Workspace")),
        KeyBinding::new(bind!("shift-d"), ToggleDiagnosticsDrawer, Some("Workspace")),
        KeyBinding::new(bind!("b"), ToggleSidebar, Some("Workspace")),
        KeyBinding::new(bind!("\\"), TogglePreview, Some("Workspace")),
        KeyBinding::new(bind!(","), OpenSettings, Some("Workspace")),
        KeyBinding::new("escape", DismissOverlay, Some("Workspace")),
        KeyBinding::new(bind!("q"), Quit, None),
    ]);
}

/// Native menu bar: Quit, File, standard Edit items (routed to the focused text field), View.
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
            MenuItem::action("Open Recent\u{2026}", OpenRecentLibrary),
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
            MenuItem::action("Toggle Sidebar", ToggleSidebar),
            MenuItem::action("Toggle Preview", TogglePreview),
            MenuItem::action("Toggle Diagnostics", ToggleDiagnosticsDrawer),
            MenuItem::separator(),
            MenuItem::action("Zoom In", ZoomIn),
            MenuItem::action("Zoom Out", ZoomOut),
            MenuItem::action("Fit Page Width", ZoomFit),
            MenuItem::action("Toggle Margin Guides", ToggleGuides),
        ]),
    ]);
}

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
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
        cx.activate(true);

        let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.0), px(520.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("MFR Studio".into()),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                app_id: Some("mil.mfrstudio.app".into()),
                ..Default::default()
            },
            |window, cx| {
                let initial_file = parse_cli_mfr_arg(std::env::args());
                let view = cx.new(|cx| WorkspaceView::new_with_file(initial_file, window, cx));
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
}
