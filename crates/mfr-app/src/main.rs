mod diagnostics;
mod editor;
mod modals;
mod preview;
mod text_input;
mod theme;
mod workspace;

use gpui::{App, Bounds, Focusable, KeyBinding, WindowBounds, WindowOptions, prelude::*, px, size};

use crate::modals::export_sign::OpenExport;
use crate::preview::{ToggleGuides, ZoomFit, ZoomIn, ZoomOut};
use crate::workspace::{
    DismissOverlay, OpenCommandPalette, OpenPeopleModal, OpenRecentLibrary, OpenTemplateGallery,
    ToggleDiagnosticsDrawer, TogglePreview, ToggleSidebar, WorkspaceView,
};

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
        KeyBinding::new("escape", DismissOverlay, Some("Workspace")),
    ]);
}

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        bind_keys(cx);
        text_input::bind_keys(cx);
        let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(|cx| WorkspaceView::new(window, cx));
                let handle = view.focus_handle(cx);
                window.focus(&handle, cx);
                view
            },
        )
        .detach();
    });
}
