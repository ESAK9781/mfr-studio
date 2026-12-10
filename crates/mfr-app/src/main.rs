mod diagnostics;
mod modals;
mod theme;
mod workspace;

use gpui::{App, Bounds, KeyBinding, WindowBounds, WindowOptions, prelude::*, px, size};

use crate::workspace::{
    DismissOverlay, OpenCommandPalette, OpenTemplateGallery, ToggleDiagnosticsDrawer,
    TogglePreview, ToggleSidebar, WorkspaceView,
};

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("cmd-k", OpenCommandPalette, None),
            KeyBinding::new("ctrl-k", OpenCommandPalette, None),
            KeyBinding::new("cmd-n", OpenTemplateGallery, None),
            KeyBinding::new("ctrl-n", OpenTemplateGallery, None),
            KeyBinding::new("cmd-shift-d", ToggleDiagnosticsDrawer, None),
            KeyBinding::new("ctrl-shift-d", ToggleDiagnosticsDrawer, None),
            KeyBinding::new("cmd-b", ToggleSidebar, None),
            KeyBinding::new("ctrl-b", ToggleSidebar, None),
            KeyBinding::new("cmd-\\", TogglePreview, None),
            KeyBinding::new("ctrl-\\", TogglePreview, None),
            KeyBinding::new("escape", DismissOverlay, None),
        ]);

        let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(WorkspaceView::new);
                let focus_handle = view.read(cx).focus_handle.clone();
                window.focus(&focus_handle, cx);
                view
            },
        )
        .detach();
    });
}
